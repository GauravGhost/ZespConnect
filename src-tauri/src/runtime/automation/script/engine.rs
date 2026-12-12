//! Runs a script on QuickJS with a memory limit, a stack limit, an optional deadline and a stop
//! token, exposing the host through a small set of native functions and `prelude.js`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::function::Constructor;
use rquickjs::{Coerced, Context, Ctx, Exception, Function, Runtime, Value as JsValue};
use serde_json::Value;

use crate::runtime::automation::script::host::ScriptHost;
use crate::runtime::automation::script::stop::StopToken;
use crate::services::automation::action::ActError;

const MAX_STACK_BYTES: usize = 1 << 20;
const PRELUDE: &str = include_str!("prelude.js");
/// How QuickJS reports an allocation over the memory limit.
const OUT_OF_MEMORY_MESSAGE: &str = "out of memory";
const INTERNAL_ERROR_NAME: &str = "InternalError";

pub struct ScriptJob<'a> {
    pub source: &'a str,
    /// The resolved parameters, visible to the script as `params`.
    pub params: Value,
    pub memory_bytes: usize,
    pub deadline: Option<Instant>,
    pub stop: StopToken,
    /// Native functions must outlive every engine lifetime, so the host cannot borrow.
    pub host: Rc<dyn ScriptHost>,
}

/// Why a run ended early. The text is what the run log shows.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum ScriptError {
    #[error("Stopped")]
    Stopped,
    #[error("Reached the time limit")]
    TimedOut,
    #[error("Out of memory")]
    OutOfMemory,
    #[error("{message}")]
    Thrown {
        message: String,
        stack: Option<String>,
    },
}

/// Runs the script to completion on the calling thread.
pub fn run_script(job: ScriptJob) -> Result<(), ScriptError> {
    let limits = RunLimits {
        stop: job.stop.clone(),
        deadline: job.deadline,
    };
    let runtime = Runtime::new().map_err(|_| ScriptError::OutOfMemory)?;
    runtime.set_memory_limit(job.memory_bytes);
    runtime.set_max_stack_size(MAX_STACK_BYTES);
    runtime.set_interrupt_handler(Some(Box::new({
        let limits = limits.clone();
        move || limits.reached()
    })));
    let context = Context::full(&runtime).map_err(|_| ScriptError::OutOfMemory)?;
    context.with(|ctx| match evaluate(&ctx, &job, &limits) {
        // The script may catch the error a stop raises and finish before the next interrupt.
        Ok(()) => limits.ending().map_or(Ok(()), Err),
        Err(error) => Err(script_error(&ctx, error, &limits)),
    })
}

/// What ends a run from outside the script.
#[derive(Clone)]
struct RunLimits {
    stop: StopToken,
    deadline: Option<Instant>,
}

impl RunLimits {
    fn reached(&self) -> bool {
        self.stop.is_stopped() || self.passed_deadline()
    }

    /// The error for a run that a stop or the deadline ended, told apart by checking the limits
    /// rather than the exception they raise.
    fn ending(&self) -> Option<ScriptError> {
        if self.stop.is_stopped() {
            Some(ScriptError::Stopped)
        } else if self.passed_deadline() {
            Some(ScriptError::TimedOut)
        } else {
            None
        }
    }

    fn passed_deadline(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Sleeps no later than the deadline. Returns false if stopped.
    fn sleep(&self, requested: Duration) -> bool {
        let duration = self.deadline.map_or(requested, |deadline| {
            requested.min(deadline.saturating_duration_since(Instant::now()))
        });
        self.stop.sleep(duration)
    }
}

fn evaluate(ctx: &Ctx, job: &ScriptJob, limits: &RunLimits) -> rquickjs::Result<()> {
    install_natives(ctx, job, limits)?;
    let params = ctx.json_parse(job.params.to_string())?;
    ctx.globals().set("params", params)?;
    ctx.eval::<JsValue, _>(PRELUDE)?;
    ctx.eval::<JsValue, _>(job.source)?;
    Ok(())
}

/// The functions `prelude.js` builds the script API on. Each turns bad arguments and host
/// failures into JavaScript exceptions.
fn install_natives<'js>(
    ctx: &Ctx<'js>,
    job: &ScriptJob,
    limits: &RunLimits,
) -> rquickjs::Result<()> {
    let globals = ctx.globals();

    let host = job.host.clone();
    globals.set(
        "__call",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, op: String, args: String| {
                call_host(&ctx, host.as_ref(), &op, &args)
            },
        )?,
    )?;

    let host = job.host.clone();
    globals.set(
        "__log",
        Function::new(ctx.clone(), move |line: String| host.log(&line))?,
    )?;

    let limits = limits.clone();
    globals.set(
        "__sleep",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, ms: f64| {
            if limits.sleep(duration_from_ms(ms)) {
                Ok(())
            } else {
                // Catchable on its own; the interrupt handler then ends the script.
                Err(Exception::throw_internal(&ctx, "Stopped"))
            }
        })?,
    )?;

    let host = job.host.clone();
    globals.set(
        "__store_get",
        Function::new(ctx.clone(), move |key: String| {
            host.store_get(&key).map(|value| value.to_string())
        })?,
    )?;

    let host = job.host.clone();
    globals.set(
        "__store_set",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String, json: String| {
                let value = serde_json::from_str(&json).map_err(|error| {
                    Exception::throw_type(&ctx, &format!("store.set needs a JSON value: {error}"))
                })?;
                host.store_set(&key, value)
                    .map_err(|message| Exception::throw_message(&ctx, &message))
            },
        )?,
    )?;

    Ok(())
}

fn call_host(ctx: &Ctx, host: &dyn ScriptHost, op: &str, args: &str) -> rquickjs::Result<String> {
    let args = serde_json::from_str(args).map_err(|error| {
        Exception::throw_type(ctx, &format!("Arguments for {op} must be JSON: {error}"))
    })?;
    host.call(op, args)
        .map_err(|error| throw_automation_error(ctx, &error))
}

/// Throws an `AutomationError` (from `prelude.js`) carrying the error's kind and closest match.
fn throw_automation_error(ctx: &Ctx, error: &ActError) -> rquickjs::Error {
    let fields = serde_json::to_value(error).unwrap_or_default();
    let field = |name: &str| fields.get(name).and_then(Value::as_str).map(str::to_owned);
    let constructed = ctx
        .globals()
        .get::<_, Constructor>("AutomationError")
        .and_then(|class| {
            class.construct::<_, JsValue>((error.to_string(), field("error"), field("closest")))
        });
    match constructed {
        Ok(exception) => ctx.throw(exception),
        Err(error) => error,
    }
}

fn duration_from_ms(ms: f64) -> Duration {
    if ms.is_nan() || ms <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(ms / 1000.0).unwrap_or(Duration::MAX)
}

fn script_error(ctx: &Ctx, error: rquickjs::Error, limits: &RunLimits) -> ScriptError {
    if let Some(ending) = limits.ending() {
        return ending;
    }
    match error {
        rquickjs::Error::Allocation => ScriptError::OutOfMemory,
        rquickjs::Error::Exception => thrown(ctx.catch()),
        other => ScriptError::Thrown {
            message: other.to_string(),
            stack: None,
        },
    }
}

fn thrown(value: JsValue) -> ScriptError {
    let Some(exception) = value.as_exception() else {
        let message = value
            .get::<Coerced<String>>()
            .map(|text| text.0)
            .unwrap_or_else(|_| format!("A {} was thrown", value.type_name()));
        return ScriptError::Thrown {
            message,
            stack: None,
        };
    };
    let message = exception.message().unwrap_or_default();
    let name = exception.get::<_, String>("name").unwrap_or_default();
    if name == INTERNAL_ERROR_NAME && message == OUT_OF_MEMORY_MESSAGE {
        return ScriptError::OutOfMemory;
    }
    ScriptError::Thrown {
        message,
        stack: exception.stack(),
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::runtime::automation::script::host::fake::FakeHost;

    const MEMORY_BYTES: usize = 64 << 20;
    const STOP_AFTER: Duration = Duration::from_millis(50);
    const STOP_WITHIN: Duration = Duration::from_millis(200);

    fn job<'a>(source: &'a str, host: &Rc<FakeHost>) -> ScriptJob<'a> {
        ScriptJob {
            source,
            params: json!({}),
            memory_bytes: MEMORY_BYTES,
            deadline: None,
            stop: StopToken::default(),
            host: host.clone(),
        }
    }

    fn run(source: &str, host: &Rc<FakeHost>) -> Result<(), ScriptError> {
        run_script(job(source, host))
    }

    /// Runs `source` on its own thread, stops it after [`STOP_AFTER`], and returns the outcome
    /// with how long the run took to end after the stop.
    fn run_and_stop(source: &'static str) -> (Result<(), ScriptError>, Duration) {
        let stop = StopToken::default();
        let runner = thread::spawn({
            let stop = stop.clone();
            move || {
                let host = Rc::new(FakeHost::default());
                run_script(ScriptJob {
                    stop,
                    ..job(source, &host)
                })
            }
        });
        thread::sleep(STOP_AFTER);
        let stopped_at = Instant::now();
        stop.stop();
        let outcome = runner.join().expect("the run thread finishes");
        (outcome, stopped_at.elapsed())
    }

    /// Its `call` waits on the stop token inside a local runtime, as an in-flight operation does.
    struct BlockingHost(StopToken);

    impl ScriptHost for BlockingHost {
        fn call(&self, _op: &str, _args: Value) -> Result<String, ActError> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a local runtime builds");
            runtime.block_on(self.0.stopped());
            Err(ActError::failed("stopped"))
        }

        fn log(&self, _line: &str) {}

        fn store_get(&self, _key: &str) -> Option<Value> {
            None
        }

        fn store_set(&self, _key: &str, _value: Value) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn stop_ends_an_in_flight_call() {
        let stop = StopToken::default();
        let runner = thread::spawn({
            let stop = stop.clone();
            move || {
                run_script(ScriptJob {
                    source: r#"waitFor({text: "Never"}, {timeoutMs: 10000})"#,
                    params: json!({}),
                    memory_bytes: MEMORY_BYTES,
                    deadline: None,
                    stop: stop.clone(),
                    host: Rc::new(BlockingHost(stop)),
                })
            }
        });
        thread::sleep(STOP_AFTER);
        let stopped_at = Instant::now();
        stop.stop();
        let outcome = runner.join().expect("the run thread finishes");

        assert_eq!(outcome, Err(ScriptError::Stopped));
        assert!(stopped_at.elapsed() < STOP_WITHIN);
    }

    #[test]
    fn calls_ops_with_api_argument_names() {
        let host = Rc::new(FakeHost::default());

        run(r#"tap({text: "Like"}); swipe([1,2],[3,4],200)"#, &host).unwrap();

        assert_eq!(
            *host.calls.borrow(),
            vec![
                ("tap".into(), json!({"target": {"text": "Like"}})),
                (
                    "swipe".into(),
                    json!({"from": [1, 2], "to": [3, 4], "ms": 200})
                ),
            ]
        );
    }

    #[test]
    fn converts_regexes_in_selectors() {
        let host = Rc::new(FakeHost::default());

        run(
            "tap({text: /^like$/i}); find({within: {textMatches: /a.b/}, near: {text: /x/}})",
            &host,
        )
        .unwrap();

        assert_eq!(
            *host.calls.borrow(),
            vec![
                (
                    "tap".into(),
                    json!({"target": {"textMatches": "(?i)^like$"}})
                ),
                (
                    "find".into(),
                    json!({"selector": {
                        "within": {"textMatches": "a.b"},
                        "near": {"textMatches": "x"}
                    }})
                ),
            ]
        );
    }

    #[test]
    fn find_returns_lines_and_an_empty_list_for_no_match() {
        let host = Rc::new(FakeHost::replying(Ok("no match".into())));
        host.replies
            .borrow_mut()
            .push_back(Ok("@e1 button Like\n@e2 button Like".into()));

        run(
            r#"log(find({text: "a"}).length); log(find({text: "b"}).length)"#,
            &host,
        )
        .unwrap();

        assert_eq!(*host.logs.borrow(), vec!["0", "2"]);
    }

    #[test]
    fn typed_errors_reach_the_script() {
        let host = Rc::new(FakeHost::replying(Err(ActError::NotFound {
            reason: "No node @e9".into(),
            closest: Some("@e3".into()),
        })));

        run(
            r#"try { tap("@e9") } catch (e) { log(e.kind + " " + e.closest) }"#,
            &host,
        )
        .unwrap();

        assert_eq!(*host.logs.borrow(), vec!["not_found @e3"]);
    }

    #[test]
    fn uncaught_errors_report_message_and_stack() {
        let host = Rc::new(FakeHost::default());

        let outcome = run(r#"throw new Error("boom")"#, &host);

        let Err(ScriptError::Thrown { message, stack }) = outcome else {
            panic!("expected a thrown error, got {outcome:?}");
        };
        assert_eq!(message, "boom");
        assert!(stack.is_some_and(|stack| stack.contains("at ")));
    }

    #[test]
    fn params_and_store_are_visible() {
        let host = Rc::new(FakeHost::default());

        run_script(ScriptJob {
            params: json!({"count": 2}),
            ..job(
                r#"store.set("n", params.count + 1); log(store.get("n"))"#,
                &host,
            )
        })
        .unwrap();

        assert_eq!(*host.logs.borrow(), vec!["3"]);
        assert_eq!(host.store.borrow().get("n"), Some(&json!(3)));
    }

    #[test]
    fn stops_a_busy_loop_quickly() {
        let (outcome, after_stop) = run_and_stop("while(true){}");

        assert_eq!(outcome, Err(ScriptError::Stopped));
        assert!(after_stop < STOP_WITHIN, "took {after_stop:?}");
    }

    #[test]
    fn stops_during_sleep() {
        let (outcome, after_stop) = run_and_stop("sleep(60000)");

        assert_eq!(outcome, Err(ScriptError::Stopped));
        assert!(after_stop < STOP_WITHIN, "took {after_stop:?}");
    }

    #[test]
    fn honours_the_deadline() {
        let host = Rc::new(FakeHost::default());

        let outcome = run_script(ScriptJob {
            deadline: Some(Instant::now() + Duration::from_millis(100)),
            ..job("while(true){}", &host)
        });

        assert_eq!(outcome, Err(ScriptError::TimedOut));
    }

    #[test]
    fn catch_cannot_swallow_a_stop() {
        let (outcome, after_stop) = run_and_stop("while(true){ try { sleep(10) } catch (e) {} }");

        assert_eq!(outcome, Err(ScriptError::Stopped));
        assert!(after_stop < STOP_WITHIN, "took {after_stop:?}");
    }

    #[test]
    fn a_caught_stop_still_ends_as_stopped() {
        let (outcome, _) = run_and_stop("try { sleep(60000) } catch (e) {}");

        assert_eq!(outcome, Err(ScriptError::Stopped));
    }

    #[test]
    fn a_sleep_past_the_deadline_ends_as_timed_out() {
        let host = Rc::new(FakeHost::default());

        let outcome = run_script(ScriptJob {
            deadline: Some(Instant::now() + Duration::from_millis(100)),
            ..job("try { sleep(60000) } catch (e) {}", &host)
        });

        assert_eq!(outcome, Err(ScriptError::TimedOut));
    }

    #[test]
    fn memory_limit_is_enforced() {
        let host = Rc::new(FakeHost::default());

        let outcome = run_script(ScriptJob {
            memory_bytes: 8 << 20,
            ..job(r#"const a=[]; while(true) a.push("x".repeat(1e5))"#, &host)
        });

        assert_eq!(outcome, Err(ScriptError::OutOfMemory));
    }

    #[test]
    fn bad_native_arguments_throw_instead_of_panicking() {
        let host = Rc::new(FakeHost::default());

        for source in ["__call(1, 2)", r#"__store_set("k", "{not json")"#] {
            let outcome = run(source, &host);
            assert!(
                matches!(outcome, Err(ScriptError::Thrown { .. })),
                "{source}: {outcome:?}"
            );
        }
    }
}
