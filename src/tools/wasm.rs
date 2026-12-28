//! Runs hooks that are WebAssembly components, with Wasmtime. Their interface is in
//! `crates/persuader-extensions/wit/hook.wit`; what they are told and answer is the same JSON as for programs.
//!
//! A component gets the WASI that the standard libraries of its language need, but nothing behind it: no files,
//! no network, no programs, no environment variables. Each call has a new instance with its own memory, so no
//! call can leave anything behind for the next one.
//!
//! The long-term support line 48 of Wasmtime gets security fixes until August 2028: take each `48.0.x`.

use anyhow::{Context, Result, anyhow, bail};
use persuader_extensions::Extension;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use wasmtime::component::{Component, InstancePre, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

const INTERFACE: &str = "persuader:hook/handler@1.0.0";
const FUNCTION: &str = "handle";
/// Of one call. A JavaScript engine needs some, and results of tools can be long.
const MAX_MEMORY: usize = 256 << 20;
/// The limit above is for one memory, and a component can have several. Languages need one or two.
const MAX_MEMORIES: usize = 4;
/// Entries of all kinds of tables, which are pointers.
const MAX_TABLE: usize = 1 << 20;
/// How much of what it writes to its error output is kept, for example why it panicked.
const MAX_ERRORS: usize = 4 << 10;
/// Instructions after which others get their turn, and a call that takes too long ends.
const YIELD_INTERVAL: u64 = 1_000_000;

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Wasmtime has its own error type.
fn plain(error: wasmtime::Error) -> anyhow::Error {
    anyhow!("{error:#}")
}

struct Runtime {
    engine: Engine,
    linker: Linker<State>,
}

fn runtime() -> Result<&'static Runtime> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|error| format!("{error:#}"))?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(|error| format!("{error:#}"))?;
        Ok(Runtime { engine, linker })
    });
    runtime.as_ref().map_err(|error| anyhow!("{error}"))
}

/// The component in the file `wasm` of an extension, translated when it is first needed.
pub struct Module {
    extension: Arc<Extension>,
    wasm: String,
    ready: Mutex<Option<InstancePre<State>>>,
}

impl Module {
    /// Sessions that use the same files share the translated component.
    pub fn of(extension: &Arc<Extension>, wasm: &str) -> Arc<Self> {
        type Known = HashMap<(PathBuf, String, String), Weak<Module>>;
        static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.get_or_insert_default();
        known.retain(|_, module| module.strong_count() > 0);
        // The same files can be in two folders, and each module looks at those of its own.
        let key = (
            extension.dir.clone(),
            extension.fingerprint.clone(),
            wasm.to_string(),
        );
        if let Some(module) = known.get(&key).and_then(Weak::upgrade) {
            return module;
        }
        let module = Arc::new(Self {
            extension: Arc::clone(extension),
            wasm: wasm.to_string(),
            ready: Mutex::new(None),
        });
        known.insert(key, Arc::downgrade(&module));
        module
    }

    /// Translating a component takes milliseconds, one with a JavaScript engine seconds.
    fn prepare(&self) -> Result<InstancePre<State>> {
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ready) = &*ready {
            return Ok(ready.clone());
        }
        let path = self.extension.dir.join(&self.wasm);
        let bytes =
            std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        // After reading, so that these are the bytes the user has allowed.
        if !self.extension.is_unchanged() {
            bail!("its files have changed since the user allowed them");
        }
        let runtime = runtime()?;
        let component = Component::from_binary(&runtime.engine, &bytes)
            .map_err(plain)
            .with_context(|| format!("`{}` is no WebAssembly component", self.wasm))?;
        let prepared = runtime
            .linker
            .instantiate_pre(&component)
            .map_err(plain)
            .with_context(|| {
                format!(
                    "`{}` needs something that persuader does not offer",
                    self.wasm
                )
            })?;
        Ok(ready.insert(prepared).clone())
    }

    /// Translates the component in the background, so that the first call need not wait for it.
    pub fn warm_up(self: &Arc<Self>) {
        let module = Arc::clone(self);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            // A mistake is reported by the call.
            runtime.spawn_blocking(move || module.prepare().map(drop));
        }
    }

    /// The answer to `input`. Dropping the future ends the call at the next `YIELD_INTERVAL`.
    pub async fn call(
        self: &Arc<Self>,
        input: String,
        limit: std::time::Duration,
    ) -> Result<String> {
        let module = Arc::clone(self);
        let prepared = tokio::task::spawn_blocking(move || module.prepare()).await??;
        let errors = MemoryOutputPipe::new(MAX_ERRORS);
        let answer = tokio::time::timeout(limit, run(&prepared, input, errors.clone()))
            .await
            .with_context(|| format!("no answer within {} seconds", limit.as_secs()))?;
        answer.map_err(|error| {
            let written = errors.contents();
            match String::from_utf8_lossy(&written).trim() {
                "" => error,
                written => error.context(written.to_string()),
            }
        })
    }
}

async fn run(
    prepared: &InstancePre<State>,
    input: String,
    errors: MemoryOutputPipe,
) -> Result<String> {
    let state = State {
        // Everything else is off unless it is switched on here.
        wasi: WasiCtx::builder().stderr(errors).build(),
        table: ResourceTable::new(),
        limits: StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY)
            .memories(MAX_MEMORIES)
            .table_elements(MAX_TABLE)
            .build(),
    };
    let mut store = Store::new(prepared.component().engine(), state);
    store.limiter(|state| &mut state.limits);
    // Time is what limits a call.
    store.set_fuel(u64::MAX).map_err(plain)?;
    store
        .fuel_async_yield_interval(Some(YIELD_INTERVAL))
        .map_err(plain)?;
    let instance = prepared
        .instantiate_async(&mut store)
        .await
        .map_err(plain)?;
    let missing = || format!("it does not export `{FUNCTION}` of the interface {INTERFACE}");
    let interface = instance
        .get_export_index(&mut store, None, INTERFACE)
        .with_context(missing)?;
    let function = instance
        .get_export_index(&mut store, Some(&interface), FUNCTION)
        .with_context(missing)?;
    let function = instance
        .get_typed_func::<(String,), (Result<String, String>,)>(&mut store, &function)
        .map_err(plain)
        .with_context(missing)?;
    let (answer,) = function
        .call_async(&mut store, (input,))
        .await
        .map_err(plain)?;
    answer.map_err(|reason| anyhow!("{reason}"))
}

#[cfg(test)]
mod tests {
    use crate::llm::ToolCallRequest;
    use crate::tools::hooks::Hooks;
    use persuader_extensions::{Extensions, Scope};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::Path;

    /// A component that runs `body` and then answers `text`, as an error or not.
    fn component(body: &str, text: &str, is_error: bool) -> String {
        let (length, error) = (text.len(), i32::from(is_error));
        let text = text.replace('"', "\\\"");
        format!(
            r#"(component
              (core module $m
                (memory (export "memory") 1)
                (global $next (mut i32) (i32.const 8192))
                (data (i32.const 1024) "{text}")
                (func (export "realloc") (param i32 i32 i32 i32) (result i32)
                  (local $start i32)
                  (local.set $start (global.get $next))
                  (global.set $next (i32.add (local.get $start) (local.get 3)))
                  (local.get $start))
                (func (export "handle") (param $input i32) (param $length i32) (result i32)
                  (i32.store8 (i32.const 16) (i32.const {error}))
                  (i32.store (i32.const 20) (i32.const 1024))
                  (i32.store (i32.const 24) (i32.const {length}))
                  {body}
                  (i32.const 16)))
              (core instance $i (instantiate $m))
              (func $handle (param "input" string) (result (result string (error string)))
                (canon lift (core func $i "handle") (memory (core memory $i "memory")) (realloc (core func $i "realloc"))))
              (instance $handler (export "handle" (func $handle)))
              (export "persuader:hook/handler@1.0.0" (instance $handler)))"#
        )
    }

    /// The hooks of an extension `kit` with this component, or whatever else `wat` is.
    fn hooks(root: &Path, event: &str, wat: &str) -> Hooks {
        let dir = root.join("kit");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/guard.wasm"), wat::parse_str(wat).unwrap()).unwrap();
        let hook = json!({"tools": ["read_file"], "wasm": "bin/guard.wasm", "timeout": 1});
        let manifest = json!({"name": "kit", "hooks": {event: [hook]}});
        std::fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
        let all = Extensions::read(&[(root.to_path_buf(), Scope::User)], None);
        let extension = all
            .find("kit")
            .unwrap_or_else(|| panic!("{:?}", all.problems));
        let mut hooks = Hooks::default();
        let warnings = hooks.add(extension, root, &BTreeMap::new(), &|_| None);
        assert!(warnings.is_empty(), "{warnings:?}");
        hooks
    }

    fn call() -> ToolCallRequest {
        ToolCallRequest {
            id: "1".to_string(),
            name: "read_file".to_string(),
            arguments: r#"{"path": "a"}"#.to_string(),
        }
    }

    #[tokio::test]
    async fn a_component_changes_arguments_and_results() {
        let temp = tempfile::tempdir().unwrap();
        let silent = hooks(temp.path(), "before_tool", &component("", "", false));
        let checked = silent.before("read_file", &call()).await;
        assert_eq!((checked.refused, checked.note), (None, None));

        let answer = component("", r#"{"arguments": {"path": "b"}}"#, false);
        let changing = hooks(temp.path(), "before_tool", &answer);
        for _ in 0..3 {
            let checked = changing.before("read_file", &call()).await;
            assert_eq!(checked.call.arguments, r#"{"path":"b"}"#);
        }

        let answer = component("", r#"{"result": "hidden"}"#, false);
        let changing = hooks(temp.path(), "after_tool", &answer);
        // Longer than a page of memory, which the component does not have: it is cut off, not persuader.
        let result = changing
            .after("read_file", &call(), "secret".repeat(20_000))
            .await;
        assert!(
            result.contains("withheld") && !result.contains("secret"),
            "{result}"
        );
        assert_eq!(
            changing.after("read_file", &call(), "secret".into()).await,
            "hidden"
        );
    }

    #[tokio::test]
    async fn a_component_that_says_no_or_fails_stops_the_call() {
        let input = "(i32.store (i32.const 20) (local.get $input)) (i32.store (i32.const 24) (local.get $length))";
        let other =
            r#"(component (import "wasi:http/types@0.2.0" (instance (export "x" (func)))))"#;
        for (wat, reason) in [
            (
                component("", r#"{"block": "not here"}"#, false),
                "said no: not here",
            ),
            (component("", "broken", true), "failed: broken"),
            (component("", "fine", false), "not understood"),
            // It gets the same as a program.
            (component(input, "", false), "unknown field `event`"),
            (
                component("(loop $l (br $l))", "", false),
                "within 1 seconds",
            ),
            (component("unreachable", "", false), "unreachable"),
            // More memory than it may have.
            (
                component(
                    "(if (i32.eq (memory.grow (i32.const 5000)) (i32.const -1)) (then unreachable))",
                    "",
                    false,
                ),
                "unreachable",
            ),
            ("(module)".to_string(), "no WebAssembly component"),
            ("(component)".to_string(), "does not export `handle`"),
            (other.to_string(), "does not offer"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let hooks = hooks(temp.path(), "before_tool", &wat);
            let refused = hooks
                .before("read_file", &call())
                .await
                .refused
                .unwrap_or_default();
            assert!(refused.contains(reason), "{reason}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_changed_component_does_not_run() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = hooks(temp.path(), "before_tool", &component("", "", false));
        assert_eq!(hooks.before("read_file", &call()).await.refused, None);
        std::fs::write(temp.path().join("kit/bin/guard.wasm"), "other").unwrap();
        let refused = hooks.before("read_file", &call()).await.refused.unwrap();
        assert!(refused.contains("files have changed"), "{refused}");
    }
}
