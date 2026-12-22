// SPDX-License-Identifier: AGPL-3.0-only
//! Runs a module with a fixed amount of work, memory, output and time.
//!
//! The module gets nothing from outside: it may import nothing, so it has no
//! network, no files, no clock and no random numbers. The same input therefore
//! always gives the same output.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use uuid::Uuid;
use wasmi::{
    CompilationMode, Config, EnforcedLimits, Engine, Instance, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TrapCode, TypedFunc, TypedResumableCall, WasmParams,
    WasmResults,
};

/// Largest module, in bytes.
pub const MAX_WASM: usize = 1024 * 1024;
const MAX_MEMORY: usize = 4 * 1024 * 1024;
const MAX_TABLE: usize = 10_000;
const MAX_OUTPUT: usize = 64 * 1024;
/// Roughly one unit for each instruction.
const MAX_FUEL: u64 = 20_000_000;
/// Fuel is handed out in slices, and the clock is read between them.
const SLICE: u64 = 500_000;
const MAX_TIME: Duration = Duration::from_millis(500);
/// Nested calls. They use memory of the interpreter, not of this thread.
const MAX_DEPTH: usize = 500;
const MAX_STACK: usize = 512 * 1024;
/// How many modules run at once, so that they cannot take every thread.
const SLOTS: usize = 4;
/// How long to wait for one of them. Only other shops can cause it, one run each, so
/// it says nothing about the extension.
const MAX_WAIT: Duration = Duration::from_secs(5);

const MEMORY: &str = "memory";
const ALLOC: &str = "lynerrum_alloc";
const RUN: &str = "lynerrum_run_v1";

static RUNNING: Semaphore = Semaphore::const_new(SLOTS);
/// The shops whose code runs now, or waits for a slot.
static TURNS: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(Mutex::default);

/// The right of one shop to run its code. There is one for each shop, so a shop with
/// many visitors and slow rules can take one slot and never all of them.
pub(crate) struct Turn(Uuid);

impl Turn {
    /// `None` while the shop's code runs elsewhere. It does not wait, so that no
    /// queue of one shop builds up in front of the slots.
    pub(crate) fn take(tenant: Uuid) -> Option<Arc<Self>> {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        turns.insert(tenant).then(|| Arc::new(Self(tenant)))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        turns.remove(&self.0);
    }
}

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .allow_start_fn(false)
        .ignore_custom_sections(true)
        .enforced_limits(EnforcedLimits::strict())
        .compilation_mode(CompilationMode::Eager)
        .set_max_recursion_depth(MAX_DEPTH)
        .set_max_stack_height(MAX_STACK)
        .wasm_multi_memory(false)
        .wasm_custom_page_sizes(false);
    Engine::new(&config)
});

/// Why a module was refused or stopped. The text is for its author.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("the file is larger than 1 MB")]
    TooLarge,
    #[error("this is not a WebAssembly module that Lynerrum can run: {0}")]
    NotAModule(String),
    #[error("the module imports `{0}`, but extensions may import nothing")]
    Imports(String),
    #[error("the module does not export {0}")]
    Missing(&'static str),
    #[error("it used too many instructions")]
    Fuel,
    #[error("it took too long")]
    Time,
    #[error("its calls are nested too deeply")]
    Depth,
    #[error("it stopped with a trap: {0}")]
    Trap(String),
    #[error("it pointed outside its memory")]
    Pointer,
    #[error("its output is larger than 64 KB")]
    OutputSize,
    #[error("its output does not fit the hook: {0}")]
    Output(String),
    #[error("the system could not run it")]
    System,
}

/// What a run gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub output: Vec<u8>,
    pub fuel_used: u64,
}

fn trap(error: &wasmi::Error) -> Fault {
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel) => Fault::Fuel,
        Some(TrapCode::StackOverflow) => Fault::Depth,
        _ => Fault::Trap(error.to_string()),
    }
}

/// Checks a module and makes it ready to run.
pub fn compile(wasm: &[u8]) -> Result<Module, Fault> {
    if wasm.len() > MAX_WASM {
        return Err(Fault::TooLarge);
    }
    let module =
        Module::new(&ENGINE, wasm).map_err(|error| Fault::NotAModule(error.to_string()))?;
    if let Some(import) = module.imports().next() {
        let name = format!("{}.{}", import.module(), import.name());
        return Err(Fault::Imports(name.chars().take(100).collect()));
    }
    Guest::start(&module)?;
    Ok(module)
}

/// A run that ended, well or not.
pub(crate) struct Done {
    pub answer: Result<Ran, Fault>,
    /// How long the shop's own code ran, without waiting and compiling.
    pub took: Duration,
}

/// Runs a module away from the threads that serve requests. `None` if there was no
/// slot for it. Whoever calls this holds no database connection: a server has few.
pub(crate) async fn run(
    turn: &Arc<Turn>,
    module: impl FnOnce() -> Result<Module, Fault> + Send + 'static,
    input: Vec<u8>,
) -> Option<Done> {
    let slot = tokio::time::timeout(MAX_WAIT, RUNNING.acquire())
        .await
        .ok()?
        .ok()?;
    let turn = Arc::clone(turn);
    let work = tokio::task::spawn_blocking(move || {
        // Both are given back when the code has really stopped, even if the visitor
        // left long before.
        let _held = (slot, turn);
        let module = module()?;
        let began = Instant::now();
        // The run watches the clock itself.
        let answer = run_here(&module, &input);
        Ok((answer, began.elapsed()))
    });
    let (answer, took) = match work.await {
        Ok(Ok(done)) => done,
        Ok(Err(fault)) => (Err(fault), Duration::ZERO),
        Err(_) => (Err(Fault::System), Duration::ZERO),
    };
    Some(Done { answer, took })
}

fn run_here(module: &Module, input: &[u8]) -> Result<Ran, Fault> {
    let mut guest = Guest::start(module)?;
    let length = i32::try_from(input.len()).map_err(|_| Fault::Pointer)?;
    let at = guest.call(guest.alloc, length)?;
    // A pointer is unsigned, but WebAssembly's numbers have no sign of their own.
    let at = usize::try_from(at.cast_unsigned()).map_err(|_| Fault::Pointer)?;
    guest
        .memory
        .write(&mut guest.store, at, input)
        .map_err(|_| Fault::Pointer)?;

    let packed = guest
        .call(guest.run, (at_i32(at)?, length))?
        .cast_unsigned();
    let start = usize::try_from(packed >> 32).map_err(|_| Fault::Pointer)?;
    let length = usize::try_from(packed & 0xffff_ffff).map_err(|_| Fault::Pointer)?;
    if length > MAX_OUTPUT {
        return Err(Fault::OutputSize);
    }
    let end = start.checked_add(length).ok_or(Fault::Pointer)?;
    let output = guest
        .memory
        .data(&guest.store)
        .get(start..end)
        .ok_or(Fault::Pointer)?
        .to_vec();
    Ok(Ran {
        output,
        fuel_used: guest.granted.saturating_sub(guest.left()),
    })
}

fn at_i32(at: usize) -> Result<i32, Fault> {
    u32::try_from(at)
        .map(u32::cast_signed)
        .map_err(|_| Fault::Pointer)
}

/// One module with memory of its own, used once.
struct Guest {
    store: Store<StoreLimits>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    run: TypedFunc<(i32, i32), i64>,
    granted: u64,
    until: Instant,
}

impl Guest {
    fn start(module: &Module) -> Result<Self, Fault> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .table_elements(MAX_TABLE)
            .instances(1)
            .memories(1)
            .tables(4)
            .build();
        let mut store = Store::new(&ENGINE, limits);
        store.limiter(|limits| limits);
        store.set_fuel(SLICE).map_err(|_| Fault::System)?;
        let instance = Linker::new(&ENGINE)
            .instantiate_and_start(&mut store, module)
            .map_err(|error| trap(&error))?;
        let memory = instance
            .get_memory(&store, MEMORY)
            .ok_or(Fault::Missing("its `memory`"))?;
        let alloc = function(&instance, &store, ALLOC)
            .ok_or(Fault::Missing("`lynerrum_alloc(i32) -> i32`"))?;
        let run = function(&instance, &store, RUN)
            .ok_or(Fault::Missing("`lynerrum_run_v1(i32, i32) -> i64`"))?;
        Ok(Self {
            store,
            memory,
            alloc,
            run,
            granted: SLICE,
            until: Instant::now() + MAX_TIME,
        })
    }

    fn left(&self) -> u64 {
        self.store.get_fuel().unwrap_or(0)
    }

    fn call<P: WasmParams, R: WasmResults>(
        &mut self,
        function: TypedFunc<P, R>,
        input: P,
    ) -> Result<R, Fault> {
        let mut state = function
            .call_resumable(&mut self.store, input)
            .map_err(|error| trap(&error))?;
        loop {
            state = match state {
                TypedResumableCall::Finished(output) => return Ok(output),
                TypedResumableCall::HostTrap(_) => return Err(Fault::System),
                TypedResumableCall::OutOfFuel(paused) => {
                    self.refill(paused.required_fuel())?;
                    paused
                        .resume(&mut self.store)
                        .map_err(|error| trap(&error))?
                }
            }
        }
    }

    fn refill(&mut self, needed: u64) -> Result<(), Fault> {
        let slice = needed.max(SLICE);
        let granted = self.granted.saturating_add(slice);
        if granted > MAX_FUEL {
            return Err(Fault::Fuel);
        }
        if Instant::now() > self.until {
            return Err(Fault::Time);
        }
        let fuel = self.left().saturating_add(slice);
        self.store.set_fuel(fuel).map_err(|_| Fault::System)?;
        self.granted = granted;
        Ok(())
    }
}

fn function<P: WasmParams, R: WasmResults>(
    instance: &Instance,
    store: &Store<StoreLimits>,
    name: &str,
) -> Option<TypedFunc<P, R>> {
    instance.get_typed_func(store, name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module whose `lynerrum_run_v1` has this body.
    fn module(body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 2)
                (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 65536)
                (func $run (export "lynerrum_run_v1") (param $at i32) (param $len i32) (result i64)
                    {body}))"#
        ))
        .unwrap()
    }

    const ECHO: &str = "(i64.or (i64.shl (i64.extend_i32_u (local.get $at)) (i64.const 32))
                                (i64.extend_i32_u (local.get $len)))";

    async fn run_body(body: &str) -> Result<Ran, Fault> {
        let turn = Turn::take(Uuid::now_v7()).unwrap();
        let module = compile(&module(body)).unwrap();
        run(&turn, move || Ok(module), b"{\"a\":1}".to_vec())
            .await
            .unwrap()
            .answer
    }

    #[tokio::test]
    async fn the_same_input_gives_the_same_output_and_cost() {
        let first = run_body(ECHO).await.unwrap();
        assert_eq!(first.output, b"{\"a\":1}");
        assert!(first.fuel_used > 0 && first.fuel_used < 1_000, "{first:?}");
        assert_eq!(run_body(ECHO).await.unwrap(), first);
    }

    #[tokio::test]
    async fn a_shop_has_one_turn_until_its_code_has_stopped() {
        let shop = Uuid::now_v7();
        let turn = Turn::take(shop).unwrap();
        assert!(Turn::take(shop).is_none());
        assert!(Turn::take(Uuid::now_v7()).is_some());
        let slow = compile(&module("(loop $again (br $again)) i64.const 0")).unwrap();
        let (tell, started) = tokio::sync::oneshot::channel();
        let begin = move || {
            let _ = tell.send(());
            std::thread::sleep(Duration::from_millis(300));
            Ok(slow)
        };
        let visitor = tokio::spawn(async move { run(&turn, begin, vec![]).await.is_some() });
        started.await.unwrap();
        // The visitor leaves, and the code goes on.
        visitor.abort();
        assert!(visitor.await.is_err());
        assert!(Turn::take(shop).is_none());
        for _ in 0..500 {
            if Turn::take(shop).is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the turn never came back");
    }

    #[tokio::test]
    async fn an_endless_loop_is_stopped() {
        let began = Instant::now();
        let fault = run_body("(loop $again (br $again)) i64.const 0").await;
        assert!(matches!(fault, Err(Fault::Fuel | Fault::Time)), "{fault:?}");
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_loop_that_costs_little_fuel_is_stopped_too() {
        // Filling memory does much work for each instruction.
        let fault = run_body(
            "(loop $again (memory.fill (i32.const 0) (i32.const 1) (i32.const 131072)) (br $again))
             i64.const 0",
        )
        .await;
        assert!(matches!(fault, Err(Fault::Fuel | Fault::Time)), "{fault:?}");
    }

    #[tokio::test]
    async fn memory_stops_growing_at_the_limit() {
        // Grows one page at a time until refused, then answers with the size: as a
        // length, so the size in pages comes back as the number of bytes.
        let ran = run_body(
            "(loop $more (br_if $more (i32.ne (memory.grow (i32.const 1)) (i32.const -1))))
             (i64.extend_i32_u (memory.size))",
        )
        .await
        .unwrap();
        assert_eq!(ran.output.len(), MAX_MEMORY / 65_536);
        let fault = run_body("(drop (memory.grow (i32.const 60000))) i64.const 0").await;
        assert_eq!(fault.unwrap().output, b"");
    }

    #[test]
    fn a_module_that_starts_with_too_much_memory_is_refused() {
        let wasm = wat::parse_str(
            r#"(module (memory (export "memory") 1000)
                (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 0)
                (func (export "lynerrum_run_v1") (param i32 i32) (result i64) i64.const 0))"#,
        )
        .unwrap();
        assert!(compile(&wasm).is_err());
    }

    #[tokio::test]
    async fn deep_recursion_is_stopped() {
        let fault = run_body("(call $run (local.get $at) (local.get $len))").await;
        assert_eq!(fault, Err(Fault::Depth));
    }

    #[tokio::test]
    async fn giant_and_misplaced_output_is_refused() {
        let too_long = format!("i64.const {}", MAX_OUTPUT + 1);
        assert_eq!(run_body(&too_long).await, Err(Fault::OutputSize));
        // Starts at the last byte of memory and goes past it.
        let outside = format!("i64.const {}", (131_071_i64 << 32) | 2);
        assert_eq!(run_body(&outside).await, Err(Fault::Pointer));
        assert_eq!(run_body("i64.const -1").await, Err(Fault::OutputSize));
    }

    #[tokio::test]
    async fn a_bad_address_for_the_input_is_refused() {
        for at in ["-1", "131070"] {
            let wasm = wat::parse_str(format!(
                r#"(module (memory (export "memory") 2)
                    (func (export "lynerrum_alloc") (param i32) (result i32) i32.const {at})
                    (func (export "lynerrum_run_v1") (param i32 i32) (result i64) i64.const 0))"#
            ))
            .unwrap();
            let turn = Turn::take(Uuid::now_v7()).unwrap();
            let done = run(&turn, move || compile(&wasm), vec![1; 10]).await;
            assert_eq!(done.unwrap().answer, Err(Fault::Pointer));
        }
    }

    #[tokio::test]
    async fn a_trap_is_an_error_and_nothing_more() {
        let fault = run_body("unreachable").await;
        assert!(matches!(fault, Err(Fault::Trap(_))), "{fault:?}");
    }

    #[test]
    fn imports_are_refused() {
        for import in [
            r#"(import "wasi_snapshot_preview1" "fd_write"
                (func (param i32 i32 i32 i32) (result i32)))"#,
            r#"(import "env" "memory" (memory 1))"#,
            r#"(import "env" "now" (global i64))"#,
        ] {
            let wasm = wat::parse_str(format!("(module {import})")).unwrap();
            assert!(matches!(compile(&wasm), Err(Fault::Imports(_))), "{import}");
        }
    }

    #[test]
    fn files_that_are_not_modules_are_refused() {
        let good = module(ECHO);
        assert!(compile(&good).is_ok());
        for bad in [
            &b""[..],
            b"\0asm",
            b"hello",
            b"(module)",
            &good[..good.len() - 3],
        ] {
            assert!(matches!(compile(bad), Err(Fault::NotAModule(_))), "{bad:?}");
        }
        assert_eq!(compile(&vec![0; MAX_WASM + 1]).err(), Some(Fault::TooLarge));
    }

    /// The feature is left out when wasmi is built, so nothing turns it off here.
    #[test]
    fn memory_with_long_addresses_is_refused() {
        let wasm = wat::parse_str(r#"(module (memory (export "memory") i64 1))"#).unwrap();
        assert!(matches!(compile(&wasm), Err(Fault::NotAModule(_))));
    }

    #[test]
    fn missing_or_misshapen_exports_are_refused() {
        for body in [
            "",
            r#"(memory (export "memory") 1)"#,
            r#"(memory (export "memory") 1)
               (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 0)"#,
            r#"(memory (export "memory") 1)
               (func (export "lynerrum_alloc") (param i64) (result i32) i32.const 0)
               (func (export "lynerrum_run_v1") (param i32 i32) (result i64) i64.const 0)"#,
        ] {
            let wasm = wat::parse_str(format!("(module {body})")).unwrap();
            assert!(matches!(compile(&wasm), Err(Fault::Missing(_))), "{body}");
        }
    }

    #[test]
    fn code_that_runs_on_start_is_refused() {
        let wasm = wat::parse_str(
            r#"(module (memory (export "memory") 1) (func $go (loop $a (br $a))) (start $go)
                (func (export "lynerrum_alloc") (param i32) (result i32) i32.const 0)
                (func (export "lynerrum_run_v1") (param i32 i32) (result i64) i64.const 0))"#,
        )
        .unwrap();
        assert!(compile(&wasm).is_err());
    }
}
