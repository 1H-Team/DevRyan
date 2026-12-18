//! The client engine's promise model (`devryan_client_engine::promise`) against the native ledger's job layer
//! (`devryan_js_layer::jobs`, proven against Node's job order by the ledger's own tests and used by the scheduler
//! core): the same programs, written once on each, must give the same trace (what ran, at which tick of a microtask
//! counter spinning beside them). The programs are the shapes the ported families and the harness's own reactions
//! make: a port's promise answer with the engine's opening reaction first, `then`/`catch` on it, a promise made by
//! `new Promise` that follows it, an async function awaiting it inside `try`/`catch`/`finally`, an async entry's
//! promise observed by the engine, resolution with a promise, `return` of a promise against `return await`, and
//! awaits of plain values interleaving.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use devryan_client_engine::ctx::{Ctx, Jobs, NoHost};
use devryan_client_engine::js::{Js, Obj, Value};
use devryan_client_engine::promise::{self, Engine, Flow, Outcome};
use devryan_js_layer::jobs::{self as layer, Promise, Resolution};

type P = Promise<i64, i64>;
type Trace = Rc<RefCell<Vec<String>>>;

const SPIN: i64 = 40;

// ------------------------------------------------------------------ the ledger's layer

fn on_layer(program: impl FnOnce(&Trace, &Rc<Cell<i64>>)) -> Vec<String> {
    let queues = layer::Jobs::new(Rc::new(|| {}));
    layer::install(queues);
    layer::on_unhandled_rejection(Rc::new(|_| {}));
    let trace: Trace = Rc::default();
    let tick = Rc::new(Cell::new(0));
    fn spin(tick: Rc<Cell<i64>>) {
        if tick.get() < SPIN {
            tick.set(tick.get() + 1);
            layer::queue_microtask(move || spin(tick));
        }
    }
    program(&trace, &tick);
    spin(tick);
    layer::checkpoint();
    trace.borrow().clone()
}

fn note(trace: &Trace, tick: &Rc<Cell<i64>>, label: &str) {
    trace.borrow_mut().push(format!("{label}@{}", tick.get()));
}

fn ok(value: i64) -> Result<Resolution<i64, i64>, i64> {
    Ok(Resolution::Value(value))
}

// ------------------------------------------------------------------ the client engine's model

/// A planted difference of the promise model named by `CLIENT_ENGINE_PLANT` (how a plant is scored here: the test
/// must fail with it), turned on once for the process.
fn planted() {
    if let Ok(id) = std::env::var("CLIENT_ENGINE_PLANT") {
        let _ = devryan_client_engine::plant::activate(&id);
    }
}

fn on_model(program: impl FnOnce(&mut Ctx<'_>, &Trace, &Rc<Cell<i64>>)) -> Vec<String> {
    on_model_as(Engine::V8, program)
}

/// `on_model` with the delivery's engine setting (decision CD6) given.
fn on_model_as(engine: Engine, program: impl FnOnce(&mut Ctx<'_>, &Trace, &Rc<Cell<i64>>)) -> Vec<String> {
    planted();
    let mut host = NoHost;
    let mut jobs = Jobs::default();
    jobs.engine = engine;
    let trace: Trace = Rc::default();
    let tick = Rc::new(Cell::new(0));
    fn spin(tick: Rc<Cell<i64>>) -> devryan_client_engine::ctx::Job {
        Box::new(move |ctx: &mut Ctx<'_>| {
            if tick.get() < SPIN {
                tick.set(tick.get() + 1);
                let next = tick.clone();
                ctx.queue(spin(next));
            }
            Ok(())
        })
    }
    {
        let mut ctx = Ctx::new(None, &mut host, &mut jobs);
        program(&mut ctx, &trace, &tick);
    }
    // The spinner starts after the program's synchronous part, as on the layer: one tick now, the next in a job.
    tick.set(tick.get() + 1);
    jobs.queue(spin(tick.clone()));
    jobs.run(None, &mut host);
    trace.borrow().clone()
}

fn num(value: &Value) -> i64 {
    value.as_number().map_or(-1, |number| number as i64)
}

fn outcome_label(outcome: &Outcome) -> String {
    match outcome {
        Ok(value) => format!("ok{}", num(value)),
        Err(value) => format!("err{}", num(value)),
    }
}

fn record(trace: &Trace, tick: &Rc<Cell<i64>>) -> impl Fn(&str) + Clone + 'static {
    let (trace, tick) = (trace.clone(), tick.clone());
    move |label: &str| trace.borrow_mut().push(format!("{label}@{}", tick.get()))
}

// ------------------------------------------------------------------ the programs

/// abort-guard: a port's promise answer (pending), the engine's opening reaction first, the module's
/// `.catch(() => {})`, a later reaction to what `.catch` made; settled from outside on the first tick.
#[test]
fn a_port_answer_s_opening_reaction_runs_before_the_module_s_catch() {
    for reject in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (raw, settle) = P::with_resolvers();
            let (t, k) = (trace.clone(), tick.clone());
            let _ = raw.then(
                move |v| {
                    note(&t, &k, &format!("open:ok{v}"));
                    ok(0)
                },
                {
                    let (t, k) = (trace.clone(), tick.clone());
                    move |e| {
                        note(&t, &k, &format!("open:err{e}"));
                        ok(0)
                    }
                },
            );
            let (t, k) = (trace.clone(), tick.clone());
            let caught = raw.catch(move |e| {
                note(&t, &k, &format!("catch{e}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let _ = caught.then_ok(move |v| {
                note(&t, &k, &format!("after{v}"));
                ok(0)
            });
            layer::queue_microtask(move || if reject { settle.reject(5) } else { settle.fulfill(5) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let raw = promise::new_promise();
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &raw,
                Box::new(move |_, outcome| {
                    n(&format!("open:{}", outcome_label(&outcome)));
                    Ok(())
                }),
            );
            let n = note.clone();
            let caught = promise::catch(
                ctx.jobs(),
                &raw,
                Box::new(move |_, e| {
                    n(&format!("catch{}", num(&e)));
                    Ok(Value::Number(0.0))
                }),
            );
            let n = note.clone();
            let _ = promise::then(
                ctx.jobs(),
                &caught,
                Some(Box::new(move |_, v| {
                    n(&format!("after{}", num(&v)));
                    Ok(Value::Number(0.0))
                })),
                None,
            );
            let raw2 = raw.clone();
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                if reject {
                    promise::settle(ctx.jobs(), &raw2, Err(Value::Number(5.0)));
                } else {
                    promise::resolve(ctx.jobs(), &raw2, Value::Number(5.0)).expect("a number");
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "reject: {reject}");
        assert!(!on_layer_trace.is_empty());
    }
}

/// session-creation's `runSessionCreation` with an immediate answer: an async function that calls the port (its
/// answer settled inside the call, before the module reacts), reacts to the request, makes a promise that follows it
/// (`waitForCreationStep`: `new Promise` whose executor reacts to the request), awaits that inside `try` and runs a
/// `finally` step after it; the engine observes the function's promise. Fulfilled, and rejected through `catch`.
#[test]
fn an_async_entry_awaiting_a_promise_that_follows_an_immediate_answer() {
    for reject in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (t, k) = (trace.clone(), tick.clone());
            let entry = layer::async_fn(async move {
                let (raw, settle) = P::with_resolvers();
                let (t1, k1) = (t.clone(), k.clone());
                let (t2, k2) = (t.clone(), k.clone());
                let _ = raw.then(
                    move |v| {
                        note(&t1, &k1, &format!("open:ok{v}"));
                        ok(0)
                    },
                    move |e| {
                        note(&t2, &k2, &format!("open:err{e}"));
                        ok(0)
                    },
                );
                if reject {
                    settle.reject(9)
                } else {
                    settle.fulfill(9)
                }
                let (t1, k1) = (t.clone(), k.clone());
                let (t2, k2) = (t.clone(), k.clone());
                let _ = raw.then(
                    move |_| {
                        note(&t1, &k1, "late");
                        ok(0)
                    },
                    move |_| {
                        note(&t2, &k2, "late-err");
                        ok(0)
                    },
                );
                let (t1, k1) = (t.clone(), k.clone());
                let (t2, k2) = (t.clone(), k.clone());
                let follow = P::executor(|resolvers| {
                    let again = resolvers.clone();
                    let _ = raw.then(
                        move |v| {
                            note(&t1, &k1, "cleanup");
                            resolvers.fulfill(v);
                            ok(0)
                        },
                        move |e| {
                            note(&t2, &k2, "cleanup-err");
                            again.reject(e);
                            ok(0)
                        },
                    );
                    Ok(())
                });
                let result = match follow.await {
                    Ok(v) => {
                        note(&t, &k, "resume");
                        Ok(v)
                    }
                    Err(e) => {
                        note(&t, &k, "caught");
                        Err(e + 100)
                    }
                };
                note(&t, &k, "finally");
                result.map(Resolution::Value)
            });
            let (t1, k1) = (trace.clone(), tick.clone());
            let (t2, k2) = (trace.clone(), tick.clone());
            let _ = entry.then(
                move |v| {
                    note(&t1, &k1, &format!("settled:ok{v}"));
                    ok(0)
                },
                move |e| {
                    note(&t2, &k2, &format!("settled:err{e}"));
                    ok(0)
                },
            );
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let n0 = note.clone();
            let entry = promise::async_call(ctx, move |ctx, task| {
                let note = n0;
                let raw = promise::new_promise();
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    &raw,
                    Box::new(move |_, outcome| {
                        n(&format!("open:{}", outcome_label(&outcome)));
                        Ok(())
                    }),
                );
                if reject {
                    promise::settle(ctx.jobs(), &raw, Err(Value::Number(9.0)));
                } else {
                    promise::resolve(ctx.jobs(), &raw, Value::Number(9.0)).expect("a number");
                }
                let (n1, n2) = (note.clone(), note.clone());
                let _ = promise::then(
                    ctx.jobs(),
                    &raw,
                    Some(Box::new(move |_, _| {
                        n1("late");
                        Ok(Value::Undefined)
                    })),
                    Some(Box::new(move |_, _| {
                        n2("late-err");
                        Ok(Value::Undefined)
                    })),
                );
                let (n1, n2) = (note.clone(), note.clone());
                let raw2 = raw.clone();
                let follow = promise::construct(ctx, move |ctx, resolve_fn, reject_fn| {
                    let _ = promise::then(
                        ctx.jobs(),
                        &raw2,
                        Some(Box::new(move |ctx, v| {
                            n1("cleanup");
                            ctx.call(&resolve_fn, &[v], "resolve")?;
                            Ok(Value::Undefined)
                        })),
                        Some(Box::new(move |ctx, e| {
                            n2("cleanup-err");
                            ctx.call(&reject_fn, &[e], "reject")?;
                            Ok(Value::Undefined)
                        })),
                    );
                    Ok(())
                })?;
                let n = note.clone();
                promise::await_value(ctx, task, Value::Object(follow), move |_, outcome| {
                    let result = match outcome {
                        Ok(v) => {
                            n("resume");
                            Ok(v)
                        }
                        Err(e) => {
                            n("caught");
                            Err(Value::Number(num(&e) as f64 + 100.0))
                        }
                    };
                    n("finally");
                    result.map(Flow::Return)
                })
            })
            .expect("no throw at the call");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &entry,
                Box::new(move |_, outcome| {
                    n(&format!("settled:{}", outcome_label(&outcome)));
                    Ok(())
                }),
            );
        });
        assert_eq!(on_model_trace, on_layer_trace, "reject: {reject}");
    }
}

/// Resolving with a native promise takes the thenable job and its reaction: two jobs later than a `then` on the
/// promise itself; a promise resolved with a pending promise follows it when it settles.
#[test]
fn resolving_with_a_promise_takes_two_jobs_more() {
    let on_layer_trace = on_layer(|trace, tick| {
        let (inner, settle) = P::with_resolvers();
        let (outer, follow) = P::with_resolvers();
        follow.resolve(Resolution::Promise(inner.clone()));
        let (t, k) = (trace.clone(), tick.clone());
        let _ = inner.then_ok(move |v| {
            note(&t, &k, &format!("inner{v}"));
            ok(0)
        });
        let (t, k) = (trace.clone(), tick.clone());
        let _ = outer.then_ok(move |v| {
            note(&t, &k, &format!("outer{v}"));
            ok(0)
        });
        let settled: P = layer::value(3);
        let (again, k2) = (P::with_resolvers(), tick.clone());
        again.1.resolve(Resolution::Promise(settled));
        let t = trace.clone();
        let _ = again.0.then_ok(move |v| {
            note(&t, &k2, &format!("settled-follow{v}"));
            ok(0)
        });
        layer::queue_microtask(move || settle.fulfill(1));
    });
    let on_model_trace = on_model(|ctx, trace, tick| {
        let note = record(trace, tick);
        let inner = promise::new_promise();
        let outer = promise::new_promise();
        promise::resolve(ctx.jobs(), &outer, Value::Object(inner.clone())).expect("a promise");
        let n = note.clone();
        let _ = promise::then(
            ctx.jobs(),
            &inner,
            Some(Box::new(move |_, v| {
                n(&format!("inner{}", num(&v)));
                Ok(Value::Undefined)
            })),
            None,
        );
        let n = note.clone();
        let _ = promise::then(
            ctx.jobs(),
            &outer,
            Some(Box::new(move |_, v| {
                n(&format!("outer{}", num(&v)));
                Ok(Value::Undefined)
            })),
            None,
        );
        let settled = promise::new_promise();
        promise::resolve(ctx.jobs(), &settled, Value::Number(3.0)).expect("a number");
        let again = promise::new_promise();
        promise::resolve(ctx.jobs(), &again, Value::Object(settled)).expect("a promise");
        let n = note.clone();
        let _ = promise::then(
            ctx.jobs(),
            &again,
            Some(Box::new(move |_, v| {
                n(&format!("settled-follow{}", num(&v)));
                Ok(Value::Undefined)
            })),
            None,
        );
        ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
            promise::resolve(ctx.jobs(), &inner, Value::Number(1.0)).expect("a number");
            Ok(())
        }));
    });
    assert_eq!(on_model_trace, on_layer_trace);
}

/// `return promise` from an async function settles its promise two jobs after `return await promise` would; awaits
/// of plain values in two tasks interleave job by job.
#[test]
fn return_of_a_promise_against_return_await_and_interleaved_awaits() {
    let on_layer_trace = on_layer(|trace, tick| {
        let (gate, open) = P::with_resolvers();
        let g = gate.clone();
        let returned = layer::async_fn(async move { Ok(Resolution::Promise(g)) });
        let g = gate.clone();
        let awaited = layer::async_fn(async move { Ok(Resolution::Value(g.await?)) });
        for (label, made) in [("returned", returned), ("awaited", awaited)] {
            let (t, k) = (trace.clone(), tick.clone());
            let _ = made.then_ok(move |v| {
                note(&t, &k, &format!("{label}{v}"));
                ok(0)
            });
        }
        for name in ["a", "b"] {
            let (t, k) = (trace.clone(), tick.clone());
            let _ = layer::async_fn::<i64, i64>(async move {
                for step in 0..3 {
                    layer::value::<i64, i64>(step).await?;
                    note(&t, &k, &format!("{name}{step}"));
                }
                ok(0)
            });
        }
        layer::queue_microtask(move || open.fulfill(2));
    });
    let on_model_trace = on_model(|ctx, trace, tick| {
        let note = record(trace, tick);
        let gate = promise::new_promise();
        let g = gate.clone();
        let returned = promise::async_call(ctx, move |_, _| Ok(Flow::Return(Value::Object(g)))).expect("returned");
        let g = gate.clone();
        let awaited = promise::async_call(ctx, move |ctx, task| {
            promise::await_value(ctx, task, Value::Object(g), |_, outcome| outcome.map(Flow::Return))
        })
        .expect("awaited");
        for (label, made) in [("returned", returned), ("awaited", awaited)] {
            let n = note.clone();
            let _ = promise::then(
                ctx.jobs(),
                &made,
                Some(Box::new(move |_, v| {
                    n(&format!("{label}{}", num(&v)));
                    Ok(Value::Undefined)
                })),
                None,
            );
        }
        for name in ["a", "b"] {
            let n = note.clone();
            fn step(ctx: &mut Ctx<'_>, task: &Obj, at: i64, name: &'static str, n: impl Fn(&str) + Clone + 'static) -> Js<Flow> {
                if at == 3 {
                    return Ok(Flow::Return(Value::Number(0.0)));
                }
                let task2 = task.clone();
                promise::await_value(ctx, task, Value::Number(at as f64), move |ctx, outcome| {
                    outcome?;
                    n(&format!("{name}{at}"));
                    step(ctx, &task2, at + 1, name, n)
                })
            }
            let _ = promise::async_call(ctx, move |ctx, task| step(ctx, task, 0, name, n)).expect("a task");
        }
        ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
            promise::resolve(ctx.jobs(), &gate, Value::Number(2.0)).expect("a number");
            Ok(())
        }));
    });
    assert_eq!(on_model_trace, on_layer_trace);
}

/// A rejection handled late is tracked until a reaction handles it; one never handled is reported once the queue ran
/// out (the layer's hook, the model's `take_unhandled`).
#[test]
fn a_rejection_is_unhandled_until_a_reaction_handles_it() {
    let reported = Rc::new(Cell::new(0));
    let queues = layer::Jobs::new(Rc::new(|| {}));
    layer::install(queues);
    let seen = reported.clone();
    layer::on_unhandled_rejection(Rc::new(move |_| seen.set(seen.get() + 1)));
    let handled: P = Promise::reject(1);
    let _ = handled.catch(|_| ok(0));
    let _left: P = Promise::reject(2);
    layer::checkpoint();
    assert_eq!(reported.get(), 1);

    let mut host = NoHost;
    let mut jobs = Jobs::default();
    let (handled, left) = (promise::new_promise(), promise::new_promise());
    promise::settle(&mut jobs, &handled, Err(Value::Number(1.0)));
    promise::settle(&mut jobs, &left, Err(Value::Number(2.0)));
    let _ = promise::catch(&mut jobs, &handled, Box::new(|_, _| Ok(Value::Undefined)));
    jobs.run(None, &mut host);
    let unhandled = jobs.take_unhandled();
    assert_eq!(unhandled.len(), 1);
    assert_eq!(num(&unhandled[0]), 2);
}

/// directory-bootstrap-request (package C7): two requests at once, each an async entry that races an async `retry`
/// (`return await` of the port's promise, the engine's opening reaction first) against an `aborted` promise and
/// awaits the race in `try`/`finally`; observed by the engine. The ports' answers settle on the first tick (the
/// first fulfilled, the second rejected), or the second's `aborted` rejects before its port settles. Each entry's
/// `finally` and settlement must come at the same tick on both, and the losers' late settles change nothing.
#[test]
fn a_race_of_an_async_retry_against_an_abort_settles_one_reaction_after_its_winner() {
    for abort_first in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let mut settles = Vec::new();
            for (name, winner_rejects) in [("a", false), ("b", true)] {
                let (port, settle) = P::with_resolvers();
                let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
                let _ = port.then(
                    move |v| {
                        note(&t1, &k1, &format!("{name}:open:ok{v}"));
                        ok(0)
                    },
                    move |e| {
                        note(&t2, &k2, &format!("{name}:open:err{e}"));
                        ok(0)
                    },
                );
                let (t, k) = (trace.clone(), tick.clone());
                let awaited = port.clone();
                let work = layer::async_fn(async move {
                    let value = awaited.await;
                    note(&t, &k, &format!("{name}:retry"));
                    value.map(Resolution::Value)
                });
                let (aborted, abort) = P::with_resolvers();
                let (t, k) = (trace.clone(), tick.clone());
                let entry = layer::async_fn(async move {
                    let raced = Promise::race(vec![Resolution::Promise(work), Resolution::Promise(aborted)]).await;
                    note(&t, &k, &format!("{name}:finally"));
                    raced.map(Resolution::Value)
                });
                let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
                let _ = entry.then(
                    move |v| {
                        note(&t1, &k1, &format!("{name}:settled:ok{v}"));
                        ok(0)
                    },
                    move |e| {
                        note(&t2, &k2, &format!("{name}:settled:err{e}"));
                        ok(0)
                    },
                );
                settles.push((settle, abort, winner_rejects));
            }
            layer::queue_microtask(move || {
                for (at, (settle, abort, rejects)) in settles.into_iter().enumerate() {
                    if abort_first && at == 1 {
                        abort.reject(70);
                    }
                    if rejects { settle.reject(at as i64) } else { settle.fulfill(at as i64) }
                }
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let mut settles = Vec::new();
            for (name, winner_rejects) in [("a", false), ("b", true)] {
                let port = promise::new_promise();
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    &port,
                    Box::new(move |_, outcome| {
                        n(&format!("{name}:open:{}", outcome_label(&outcome)));
                        Ok(())
                    }),
                );
                let (n, awaited) = (note.clone(), port.clone());
                let work = promise::async_call(ctx, move |ctx, task| {
                    promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                        n(&format!("{name}:retry"));
                        outcome.map(Flow::Return)
                    })
                })
                .expect("work");
                let aborted = promise::new_promise();
                let (n, against) = (note.clone(), aborted.clone());
                let entry = promise::async_call(ctx, move |ctx, task| {
                    let raced = promise::race(ctx, &[Value::Object(work), Value::Object(against)])?;
                    promise::await_value(ctx, task, Value::Object(raced), move |_, outcome| {
                        n(&format!("{name}:finally"));
                        outcome.map(Flow::Return)
                    })
                })
                .expect("entry");
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    &entry,
                    Box::new(move |_, outcome| {
                        n(&format!("{name}:settled:{}", outcome_label(&outcome)));
                        Ok(())
                    }),
                );
                settles.push((port, aborted, winner_rejects));
            }
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                for (at, (port, aborted, rejects)) in settles.into_iter().enumerate() {
                    if abort_first && at == 1 {
                        promise::settle(ctx.jobs(), &aborted, Err(Value::Number(70.0)));
                    }
                    if rejects {
                        promise::settle(ctx.jobs(), &port, Err(Value::Number(at as f64)));
                    } else {
                        promise::resolve(ctx.jobs(), &port, Value::Number(at as f64)).expect("a number");
                    }
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "abort first: {abort_first}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("b:settled:err")), "{on_model_trace:?}");
    }
}

/// event-pipeline (package C8): the connection loop's async IIFE with `.finally(flushAll)`: `flushAll` runs in the
/// reaction's job, and the derived promise follows `Promise.resolve(result).then(...)` (V8's steps, the layer's);
/// fulfilled and rejected, a reaction on the derived promise observing when it settles. The engine-dependent site
/// `event-pipeline.loop` (decision CD6) under the V8 setting.
#[test]
fn a_finally_callback_runs_one_job_after_its_promise_and_its_derived_promise_follows_a_promise() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (port, settle) = P::with_resolvers();
            let (t, k) = (trace.clone(), tick.clone());
            let entry = layer::async_fn(async move {
                let value = port.await;
                note(&t, &k, "body");
                value.map(Resolution::Value)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let derived = entry.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
            let _ = derived.then(
                move |v| {
                    note(&t1, &k1, &format!("settled:ok{v}"));
                    ok(0)
                },
                move |e| {
                    note(&t2, &k2, &format!("settled:err{e}"));
                    ok(0)
                },
            );
            layer::queue_microtask(move || if rejects { settle.reject(4) } else { settle.fulfill(3) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let port = promise::new_promise();
            let (n, awaited) = (note.clone(), port.clone());
            let entry = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                    n("body");
                    outcome.map(Flow::Return)
                })
            })
            .expect("entry");
            let n = note.clone();
            let derived = promise::finally_by_engine(
                ctx.jobs(),
                &entry,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Number(0.0))
                }),
                "event-pipeline.loop",
            );
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &derived,
                Box::new(move |_, outcome| {
                    n(&format!("settled:{}", outcome_label(&outcome)));
                    Ok(())
                }),
            );
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                if rejects {
                    promise::settle(ctx.jobs(), &port, Err(Value::Number(4.0)));
                } else {
                    promise::resolve(ctx.jobs(), &port, Value::Number(3.0)).expect("a number");
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("finally@")), "{on_model_trace:?}");
    }
}

/// event-pipeline (package C8): a port that wraps its answers hands the module `raw.then(v => v, e => { throw e })`,
/// the engine's opening reaction registered on that; the SSE loop awaits it, calls `next()` (a second wrapped answer,
/// settled one generation after its call), awaits that, then awaits a settled promise (the yield) before going on.
#[test]
fn a_wrapped_answer_awaited_by_the_stream_loop_settles_one_job_after_its_port() {
    let on_layer_trace = on_layer(|trace, tick| {
        let (first, settle_first) = P::with_resolvers();
        let wrapped = first.then(ok, Err);
        let (t, k) = (trace.clone(), tick.clone());
        let _ = wrapped.then_ok(move |v| {
            note(&t, &k, &format!("open1:ok{v}"));
            ok(0)
        });
        let (t, k) = (trace.clone(), tick.clone());
        let _task = layer::async_fn(async move {
            let got = wrapped.await;
            note(&t, &k, "got1");
            let (second, settle_second) = P::with_resolvers();
            let wrapped_second = second.then(ok, Err);
            let (t2, k2) = (t.clone(), k.clone());
            let _ = wrapped_second.then_ok(move |v| {
                note(&t2, &k2, &format!("open2:ok{v}"));
                ok(0)
            });
            layer::queue_microtask(move || settle_second.fulfill(2));
            let _ = wrapped_second.await;
            note(&t, &k, "got2");
            let _ = Promise::<i64, i64>::resolve(Resolution::Value(0)).await;
            note(&t, &k, "yielded");
            got.map(Resolution::Value)
        });
        layer::queue_microtask(move || settle_first.fulfill(1));
    });
    let on_model_trace = on_model(|ctx, trace, tick| {
        let note = record(trace, tick);
        let first = promise::new_promise();
        let wrapped = promise::then(ctx.jobs(), &first, None, None);
        let n = note.clone();
        promise::react(
            ctx.jobs(),
            &wrapped,
            Box::new(move |_, outcome| {
                n(&format!("open1:{}", outcome_label(&outcome)));
                Ok(())
            }),
        );
        let n = note.clone();
        let _task = promise::async_call(ctx, move |ctx, task| {
            let task_on = task.clone();
            promise::await_value(ctx, task, Value::Object(wrapped), move |ctx, outcome| {
                n("got1");
                let got = outcome?;
                let second = promise::new_promise();
                let wrapped_second = promise::then(ctx.jobs(), &second, None, None);
                let n2 = n.clone();
                promise::react(
                    ctx.jobs(),
                    &wrapped_second,
                    Box::new(move |_, outcome| {
                        n2(&format!("open2:{}", outcome_label(&outcome)));
                        Ok(())
                    }),
                );
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                    promise::resolve(ctx.jobs(), &second, Value::Number(2.0)).expect("a number");
                    Ok(())
                }));
                let task_again = task_on.clone();
                promise::await_value(ctx, &task_on, Value::Object(wrapped_second), move |ctx, _| {
                    n("got2");
                    promise::await_value(ctx, &task_again, Value::Number(0.0), move |_, _| {
                        n("yielded");
                        Ok(Flow::Return(got))
                    })
                })
            })
        })
        .expect("task");
        ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
            promise::resolve(ctx.jobs(), &first, Value::Number(1.0)).expect("a number");
            Ok(())
        }));
    });
    assert_eq!(on_model_trace, on_layer_trace);
    assert!(on_model_trace.iter().any(|line| line.starts_with("yielded@")), "{on_model_trace:?}");
}

/// bootstrap (package C9): `await Promise.allSettled([retry(() => port().then(handle)), ...])` with a plain value
/// among the items, as `bootstrapGlobal` and `bootstrapDirectory` make it: each port answer wrapped
/// (`raw.then(v => v, e => { throw e })`), a handler on it, an async `return await` around that; the two answers settle
/// in one job, one fulfilled and one rejected, in either order. A reaction on the `allSettled` promise and the entry's
/// await observe when it fulfils and what it lists (by index, with each item's status); an empty `allSettled` beside
/// it fulfils at once.
#[test]
fn all_settled_fulfils_in_the_reaction_job_of_its_last_item_and_lists_by_index() {
    for b_first in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let label = |results: &Vec<Result<i64, i64>>| {
                results
                    .iter()
                    .map(|result| match result {
                        Ok(value) => format!("fulfilled{value}"),
                        Err(reason) => format!("rejected{reason}"),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let mut ports = Vec::new();
            let mut items = Vec::new();
            for name in ["a", "b"] {
                let (raw, settle) = P::with_resolvers();
                let wrapped = raw.then(ok, Err);
                let (t, k) = (trace.clone(), tick.clone());
                let handled = wrapped.then(
                    move |v| {
                        note(&t, &k, &format!("{name}:handled"));
                        ok(v + 10)
                    },
                    Err,
                );
                let retried = layer::async_fn(async move { handled.await.map(Resolution::Value) });
                items.push(Resolution::Promise(retried));
                ports.push(settle);
            }
            items.push(Resolution::Value(7));
            let all = Promise::all_settled(items);
            let (t, k) = (trace.clone(), tick.clone());
            let _ = all.then_ok(move |results| {
                note(&t, &k, &format!("all:{}", label(&results)));
                Ok(Resolution::Value(()))
            });
            let (t, k) = (trace.clone(), tick.clone());
            let _ = Promise::<i64, i64>::all_settled(Vec::new()).then_ok(move |results| {
                note(&t, &k, &format!("empty:{}", results.len()));
                Ok(Resolution::Value(()))
            });
            let (t, k) = (trace.clone(), tick.clone());
            let _entry = layer::async_fn(async move {
                let results = all.await;
                note(&t, &k, &format!("entry:{}", results.as_ref().map(label).unwrap_or_default()));
                Ok::<Resolution<i64, i64>, i64>(Resolution::Value(0))
            });
            layer::queue_microtask(move || {
                let mut ports = ports.into_iter();
                let (a, b) = (ports.next().expect("a"), ports.next().expect("b"));
                if b_first {
                    b.reject(2);
                    a.fulfill(1);
                } else {
                    a.fulfill(1);
                    b.reject(2);
                }
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let label = |results: &Value| -> String {
                let Value::Object(array) = results else { return "?".into() };
                array
                    .elements()
                    .and_then(Result::ok)
                    .unwrap_or_default()
                    .iter()
                    .map(|entry| {
                        let status = devryan_client_engine::js::get_opt(entry, "status");
                        let key = if status.is_str("fulfilled") { "value" } else { "reason" };
                        let text = status.as_str().map(|text| String::from_utf16_lossy(text)).unwrap_or_default();
                        format!("{text}{}", num(&devryan_client_engine::js::get_opt(entry, key)))
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let mut ports = Vec::new();
            let mut items = Vec::new();
            for name in ["a", "b"] {
                let raw = promise::new_promise();
                let wrapped = promise::then(ctx.jobs(), &raw, None, None);
                let n = note.clone();
                let handled = promise::then(
                    ctx.jobs(),
                    &wrapped,
                    Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                        n(&format!("{name}:handled"));
                        Ok(Value::Number(num(&v) as f64 + 10.0))
                    })),
                    None,
                );
                let retried = promise::async_call(ctx, move |ctx, task| {
                    promise::await_value(ctx, task, Value::Object(handled), |_, outcome| outcome.map(Flow::Return))
                })
                .expect("retried");
                items.push(Value::Object(retried));
                ports.push(raw);
            }
            items.push(Value::Number(7.0));
            let all = promise::all_settled(ctx, &items).expect("allSettled");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &all,
                Box::new(move |_, outcome| {
                    n(&format!("all:{}", label(&outcome.unwrap_or(Value::Undefined))));
                    Ok(())
                }),
            );
            let empty = promise::all_settled(ctx, &[]).expect("empty allSettled");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &empty,
                Box::new(move |_, outcome| {
                    let count = match outcome {
                        Ok(Value::Object(array)) => array.array_len().unwrap_or(0),
                        _ => 99,
                    };
                    n(&format!("empty:{count}"));
                    Ok(())
                }),
            );
            let n = note.clone();
            let _entry = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(all), move |_, outcome| {
                    n(&format!("entry:{}", label(&outcome.unwrap_or(Value::Undefined))));
                    Ok(Flow::Return(Value::Number(0.0)))
                })
            })
            .expect("entry");
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                let (a, b) = (ports[0].clone(), ports[1].clone());
                if b_first {
                    promise::settle(ctx.jobs(), &b, Err(Value::Number(2.0)));
                    promise::resolve(ctx.jobs(), &a, Value::Number(1.0)).expect("a number");
                } else {
                    promise::resolve(ctx.jobs(), &a, Value::Number(1.0)).expect("a number");
                    promise::settle(ctx.jobs(), &b, Err(Value::Number(2.0)));
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "b first: {b_first}");
        assert!(
            on_model_trace.iter().any(|line| line.starts_with("entry:fulfilled11,rejected2,fulfilled7@")),
            "{on_model_trace:?}"
        );
    }
}

/// session-history (package C16b): `ensureRenderable` with metadata to fetch. `startMetadata` holds
/// `retry(() => sdk.session.get(...).then(unwrap)).then(handle).catch(log).finally(cleanup)` (the engine-dependent
/// site `session-history.startMetadata` under the V8 setting: the derived promise follows
/// `Promise.resolve(undefined).then(...)`), and the entry awaits `Promise.all([metadata, loader.ensure(...)])`; each
/// port answer has the engine's opening reaction first, and the engine observes the entry's promise. The two answers
/// settle in one job in either order, or the metadata request rejects (caught by the `.catch`).
#[test]
fn ensure_renderable_awaits_the_held_finally_of_its_metadata_beside_the_loader_through_promise_all() {
    for (get_first, get_rejects) in [(true, false), (false, false), (true, true)] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (get, settle_get) = P::with_resolvers();
            let (ensure, settle_ensure) = P::with_resolvers();
            for (name, port) in [("get", &get), ("ensure", &ensure)] {
                let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
                let _ = port.then(
                    move |v| {
                        note(&t1, &k1, &format!("{name}:open:ok{v}"));
                        ok(0)
                    },
                    move |e| {
                        note(&t2, &k2, &format!("{name}:open:err{e}"));
                        ok(0)
                    },
                );
            }
            let unwrapped = get.then_ok(|v| ok(v + 1));
            let retried = layer::async_fn(async move { unwrapped.await.map(Resolution::Value) });
            let (t, k) = (trace.clone(), tick.clone());
            let handled = retried.then_ok(move |v| {
                note(&t, &k, &format!("handled{v}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let caught = handled.catch(move |e| {
                note(&t, &k, &format!("caught{e}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let metadata = caught.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let entry = layer::async_fn(async move {
                let all = Promise::all(vec![Resolution::Promise(metadata), Resolution::Promise(ensure)]).await;
                note(&t, &k, &format!("all:{}", all.as_ref().map(|values| format!("{values:?}")).unwrap_or_default()));
                all.map(|_| Resolution::Value(1))
            });
            let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
            let _ = entry.then(
                move |v| {
                    note(&t1, &k1, &format!("settled:ok{v}"));
                    ok(0)
                },
                move |e| {
                    note(&t2, &k2, &format!("settled:err{e}"));
                    ok(0)
                },
            );
            layer::queue_microtask(move || {
                let get = move || if get_rejects { settle_get.reject(9) } else { settle_get.fulfill(5) };
                if get_first {
                    get();
                    settle_ensure.fulfill(6);
                } else {
                    settle_ensure.fulfill(6);
                    get();
                }
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let (get, ensure) = (promise::new_promise(), promise::new_promise());
            for (name, port) in [("get", &get), ("ensure", &ensure)] {
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    port,
                    Box::new(move |_, outcome| {
                        n(&format!("{name}:open:{}", outcome_label(&outcome)));
                        Ok(())
                    }),
                );
            }
            let unwrapped = promise::then(
                ctx.jobs(),
                &get,
                Some(Box::new(|_: &mut Ctx<'_>, v: Value| Ok(Value::Number(num(&v) as f64 + 1.0)))),
                None,
            );
            let retried = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(unwrapped), |_, outcome| outcome.map(Flow::Return))
            })
            .expect("retry");
            let n = note.clone();
            let handled = promise::then(
                ctx.jobs(),
                &retried,
                Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                    n(&format!("handled{}", num(&v)));
                    Ok(Value::Number(0.0))
                })),
                None,
            );
            let n = note.clone();
            let caught = promise::catch(
                ctx.jobs(),
                &handled,
                Box::new(move |_: &mut Ctx<'_>, e: Value| {
                    n(&format!("caught{}", num(&e)));
                    Ok(Value::Number(0.0))
                }),
            );
            let n = note.clone();
            let metadata = promise::finally_by_engine(
                ctx.jobs(),
                &caught,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "session-history.startMetadata",
            );
            let (n, waited) = (note.clone(), ensure.clone());
            let entry = promise::async_call(ctx, move |ctx, task| {
                let all = promise::all(ctx, &[Value::Object(metadata), Value::Object(waited)])?;
                promise::await_value(ctx, task, Value::Object(all), move |_, outcome| {
                    let listed = match &outcome {
                        Ok(Value::Object(array)) => format!(
                            "{:?}",
                            array
                                .elements()
                                .and_then(Result::ok)
                                .unwrap_or_default()
                                .iter()
                                .map(|v| if matches!(v, Value::Undefined) { 0 } else { num(v) })
                                .collect::<Vec<_>>()
                        ),
                        _ => String::new(),
                    };
                    n(&format!("all:{listed}"));
                    outcome.map(|_| Flow::Return(Value::Number(1.0)))
                })
            })
            .expect("entry");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &entry,
                Box::new(move |_, outcome| {
                    n(&format!("settled:{}", outcome_label(&outcome)));
                    Ok(())
                }),
            );
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                let settle_get = |ctx: &mut Ctx<'_>| {
                    if get_rejects {
                        promise::settle(ctx.jobs(), &get, Err(Value::Number(9.0)));
                    } else {
                        promise::resolve(ctx.jobs(), &get, Value::Number(5.0)).expect("a number");
                    }
                };
                if get_first {
                    settle_get(ctx);
                    promise::resolve(ctx.jobs(), &ensure, Value::Number(6.0)).expect("a number");
                } else {
                    promise::resolve(ctx.jobs(), &ensure, Value::Number(6.0)).expect("a number");
                    settle_get(ctx);
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "get first: {get_first}, get rejects: {get_rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("settled:ok1@")), "{on_model_trace:?}");
    }
}

/// `Promise.all` (package C16b) on its own: two wrapped port answers and a plain value; both fulfil (in either order),
/// or one rejects first (the promise rejects in that reaction's job, the other's late fulfilment changes nothing); an
/// empty `Promise.all` beside it fulfils at once. A reaction on the promise and an async entry's await observe it.
#[test]
fn promise_all_fulfils_with_the_last_item_and_rejects_with_the_first_rejection() {
    for (b_first, b_rejects) in [(false, false), (true, false), (true, true)] {
        let on_layer_trace = on_layer(|trace, tick| {
            let mut ports = Vec::new();
            let mut items = Vec::new();
            for name in ["a", "b"] {
                let (raw, settle) = P::with_resolvers();
                let wrapped = raw.then(ok, Err);
                let (t, k) = (trace.clone(), tick.clone());
                let _ = wrapped.then_ok(move |v| {
                    note(&t, &k, &format!("{name}:open{v}"));
                    ok(0)
                });
                items.push(Resolution::Promise(wrapped));
                ports.push(settle);
            }
            items.push(Resolution::Value(7));
            let all = Promise::all(items);
            let label = |values: &Vec<i64>| values.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
            let _ = all.then(
                move |values| {
                    note(&t1, &k1, &format!("all:ok{}", label(&values)));
                    Ok(Resolution::Value(()))
                },
                move |e| {
                    note(&t2, &k2, &format!("all:err{e}"));
                    Ok(Resolution::Value(()))
                },
            );
            let (t, k) = (trace.clone(), tick.clone());
            let _ = Promise::<i64, i64>::all(Vec::new()).then_ok(move |values| {
                note(&t, &k, &format!("empty:{}", values.len()));
                Ok(Resolution::Value(()))
            });
            let (t, k) = (trace.clone(), tick.clone());
            let _entry = layer::async_fn(async move {
                let values = all.await;
                note(&t, &k, &format!("entry:{}", values.as_ref().map(label).unwrap_or_else(|e| format!("err{e}"))));
                Ok::<Resolution<i64, i64>, i64>(Resolution::Value(0))
            });
            layer::queue_microtask(move || {
                let mut ports = ports.into_iter();
                let (a, b) = (ports.next().expect("a"), ports.next().expect("b"));
                let b_settle = move || if b_rejects { b.reject(2) } else { b.fulfill(2) };
                if b_first {
                    b_settle();
                    a.fulfill(1);
                } else {
                    a.fulfill(1);
                    b_settle();
                }
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let label = |values: &Value| -> String {
                let Value::Object(array) = values else { return "?".into() };
                array
                    .elements()
                    .and_then(Result::ok)
                    .unwrap_or_default()
                    .iter()
                    .map(|v| num(v).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let mut ports = Vec::new();
            let mut items = Vec::new();
            for name in ["a", "b"] {
                let raw = promise::new_promise();
                let wrapped = promise::then(ctx.jobs(), &raw, None, None);
                let n = note.clone();
                let _ = promise::then(
                    ctx.jobs(),
                    &wrapped,
                    Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                        n(&format!("{name}:open{}", num(&v)));
                        Ok(Value::Number(0.0))
                    })),
                    None,
                );
                items.push(Value::Object(wrapped));
                ports.push(raw);
            }
            items.push(Value::Number(7.0));
            let all = promise::all(ctx, &items).expect("all");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &all,
                Box::new(move |_, outcome| {
                    match outcome {
                        Ok(values) => n(&format!("all:ok{}", label(&values))),
                        Err(e) => n(&format!("all:err{}", num(&e))),
                    }
                    Ok(())
                }),
            );
            let empty = promise::all(ctx, &[]).expect("empty all");
            let n = note.clone();
            promise::react(
                ctx.jobs(),
                &empty,
                Box::new(move |_, outcome| {
                    let count = match outcome {
                        Ok(Value::Object(array)) => array.array_len().unwrap_or(0),
                        _ => 99,
                    };
                    n(&format!("empty:{count}"));
                    Ok(())
                }),
            );
            let n = note.clone();
            let _entry = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(all), move |_, outcome| {
                    match outcome {
                        Ok(values) => n(&format!("entry:{}", label(&values))),
                        Err(e) => n(&format!("entry:err{}", num(&e))),
                    }
                    Ok(Flow::Return(Value::Number(0.0)))
                })
            })
            .expect("entry");
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                let (a, b) = (ports[0].clone(), ports[1].clone());
                let b_settle = |ctx: &mut Ctx<'_>| {
                    if b_rejects {
                        promise::settle(ctx.jobs(), &b, Err(Value::Number(2.0)));
                    } else {
                        promise::resolve(ctx.jobs(), &b, Value::Number(2.0)).expect("a number");
                    }
                };
                if b_first {
                    b_settle(ctx);
                    promise::resolve(ctx.jobs(), &a, Value::Number(1.0)).expect("a number");
                } else {
                    promise::resolve(ctx.jobs(), &a, Value::Number(1.0)).expect("a number");
                    b_settle(ctx);
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "b first: {b_first}, b rejects: {b_rejects}");
        let expected = if b_rejects { "entry:err2@" } else { "entry:1,2,7@" };
        assert!(on_model_trace.iter().any(|line| line.starts_with(expected)), "{on_model_trace:?}");
    }
}

/// provider-catalog-recovery (package C13): `Promise.resolve().then(async () => { await port }).catch(() => {})
/// .finally(() => pending.delete(scope))`, a reaction on the derived promise observing when it settles (in the product
/// only the closure's `pending` Map holds it). The engine-dependent site `provider-catalog-recovery.operation`
/// (decision CD6) under the V8 setting; the port fulfils or rejects.
#[test]
fn a_reload_s_finally_runs_one_job_after_its_catch_and_its_derived_promise_follows_a_promise() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (port, settle) = P::with_resolvers();
            let (t, k) = (trace.clone(), tick.clone());
            let loaded = Promise::<i64, i64>::resolve(Resolution::Value(0)).then_ok(move |_| {
                let (t, k) = (t.clone(), k.clone());
                Ok(Resolution::Promise(layer::async_fn(async move {
                    let value = port.await;
                    note(&t, &k, "reloaded");
                    value.map(Resolution::Value)
                })))
            });
            let caught = loaded.catch(|_| ok(0));
            let (t, k) = (trace.clone(), tick.clone());
            let derived = caught.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let _ = derived.then_ok(move |v| {
                note(&t, &k, &format!("settled{v}"));
                ok(0)
            });
            layer::queue_microtask(move || if rejects { settle.reject(4) } else { settle.fulfill(3) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let port = promise::new_promise();
            let started = promise::promise_resolve(ctx, Value::Undefined).expect("Promise.resolve()");
            let (n, awaited) = (note.clone(), port.clone());
            let loaded = promise::then(
                ctx.jobs(),
                &started,
                Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                    let task = promise::async_call(ctx, move |ctx, task| {
                        promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                            n("reloaded");
                            outcome.map(Flow::Return)
                        })
                    })?;
                    Ok(Value::Object(task))
                })),
                None,
            );
            let caught = promise::catch(ctx.jobs(), &loaded, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Number(0.0))));
            let n = note.clone();
            let derived = promise::finally_by_engine(
                ctx.jobs(),
                &caught,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "provider-catalog-recovery.operation",
            );
            let n = note.clone();
            let _ = promise::then(
                ctx.jobs(),
                &derived,
                Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                    n(&format!("settled{}", num(&v)));
                    Ok(Value::Number(0.0))
                })),
                None,
            );
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                if rejects {
                    promise::settle(ctx.jobs(), &port, Err(Value::Number(4.0)));
                } else {
                    promise::resolve(ctx.jobs(), &port, Value::Number(3.0)).expect("a number");
                }
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("settled")), "{on_model_trace:?}");
    }
}

/// The two settings of an engine-dependent `.finally` (decision CD6), measured as the engines measure it: on one
/// settled promise (fulfilled, then rejected), a `then` and a `.finally(() => undefined).then(...)`, with a microtask
/// counter spinning. The same program in JavaScript gives a lag of 3 on Node (V8) and 1 on Bun
/// (JavaScriptCore) for both outcomes (package report C16b). The V8 setting is the layer's `.finally`, which the
/// programs above check against the layer; this pins the JavaScriptCore setting to Bun's measured count.
#[test]
fn an_engine_dependent_finally_takes_three_jobs_under_v8_and_one_under_javascriptcore() {
    for rejected in [false, true] {
        for (engine, expected) in [(Engine::V8, 3), (Engine::JavaScriptCore, 1)] {
            let trace = on_model_as(engine, |ctx, trace, tick| {
                let note = record(trace, tick);
                let settled = promise::new_promise();
                promise::settle(ctx.jobs(), &settled, if rejected { Err(Value::Number(1.0)) } else { Ok(Value::Number(1.0)) });
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    &settled,
                    Box::new(move |_, _| {
                        n("then");
                        Ok(())
                    }),
                );
                let derived = promise::finally_by_engine(
                    ctx.jobs(),
                    &settled,
                    Rc::new(|_: &mut Ctx<'_>| Ok(Value::Undefined)),
                    "session-history.startMetadata",
                );
                let n = note.clone();
                promise::react(
                    ctx.jobs(),
                    &derived,
                    Box::new(move |_, _| {
                        n("finally");
                        Ok(())
                    }),
                );
            });
            let at = |label: &str| -> i64 {
                trace
                    .iter()
                    .find_map(|line| line.strip_prefix(&format!("{label}@")).and_then(|tick| tick.parse().ok()))
                    .unwrap_or(-100)
            };
            assert_eq!(at("finally") - at("then"), expected, "{engine:?}, rejected: {rejected}: {trace:?}");
        }
    }
}

/// What a program observes of a derived promise on the model: a reaction noting how it settled.
fn observe(ctx: &mut Ctx<'_>, promise: &Obj, note: impl Fn(&str) + 'static, label: &'static str) {
    promise::react(
        ctx.jobs(),
        promise,
        Box::new(move |_, outcome| {
            note(&format!("{label}:{}", outcome_label(&outcome)));
            Ok(())
        }),
    );
}

/// The same observation on the layer.
fn observe_layer(trace: &Trace, tick: &Rc<Cell<i64>>, promise: &P, label: &'static str) {
    let (t1, k1, t2, k2) = (trace.clone(), tick.clone(), trace.clone(), tick.clone());
    let _ = promise.then(
        move |v| {
            note(&t1, &k1, &format!("{label}:ok{v}"));
            ok(0)
        },
        move |e| {
            note(&t2, &k2, &format!("{label}:err{e}"));
            ok(0)
        },
    );
}

/// A port's promise answer with the engine's opening reaction first, on the layer.
fn opened_port_layer(trace: &Trace, tick: &Rc<Cell<i64>>) -> (P, layer::Resolvers<i64, i64>) {
    let (port, settle) = P::with_resolvers();
    observe_layer(trace, tick, &port, "port:open");
    (port, settle)
}

/// A port's promise answer with the engine's opening reaction first, on the model.
fn opened_port_model(ctx: &mut Ctx<'_>, note: impl Fn(&str) + 'static) -> Obj {
    let port = promise::new_promise();
    observe(ctx, &port, note, "port:open");
    port
}

/// Settles the model's port in a job (as the layer's `queue_microtask` does).
fn settle_model_port(ctx: &mut Ctx<'_>, port: Obj, rejects: bool) {
    ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
        if rejects {
            promise::settle(ctx.jobs(), &port, Err(Value::Number(4.0)));
        } else {
            promise::resolve(ctx.jobs(), &port, Value::Number(3.0)).expect("a number");
        }
        Ok(())
    }));
}

/// session-message-loader (package C16c): `startLoad`'s `Promise.resolve().then(() => run(isCurrent)).then(() =>
/// finish(...)).catch(...).finally(() => { if (entry.inflight === promise) entry.inflight = null })`, where `run` is an
/// async function awaiting a port's answer; the derived promise is the entry's `inflight`, which an async caller awaits
/// (`ensure`'s caller, `loadOlder`'s chained reload) and a reaction observes. The engine-dependent site
/// `session-message-loader.startLoad` under the V8 setting; the port fulfils or rejects.
#[test]
fn a_load_s_inflight_promise_is_the_finally_of_its_run_and_follows_a_promise_under_v8() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (port, settle) = opened_port_layer(trace, tick);
            let (t, k) = (trace.clone(), tick.clone());
            let ran = Promise::<i64, i64>::resolve(Resolution::Value(0)).then_ok(move |_| {
                let (t, k) = (t.clone(), k.clone());
                Ok(Resolution::Promise(layer::async_fn(async move {
                    let value = port.await;
                    note(&t, &k, "ran");
                    value.map(Resolution::Value)
                })))
            });
            let (t, k) = (trace.clone(), tick.clone());
            let finished = ran.then_ok(move |v| {
                note(&t, &k, &format!("finish{v}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let failed = finished.catch(move |e| {
                note(&t, &k, &format!("caught{e}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let inflight = failed.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            observe_layer(trace, tick, &inflight, "inflight");
            let (t, k) = (trace.clone(), tick.clone());
            let caller = layer::async_fn(async move {
                let value = inflight.await;
                note(&t, &k, "awaited");
                value.map(|_| Resolution::Value(1))
            });
            observe_layer(trace, tick, &caller, "caller");
            layer::queue_microtask(move || if rejects { settle.reject(4) } else { settle.fulfill(3) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let port = opened_port_model(ctx, note.clone());
            let started = promise::promise_resolve(ctx, Value::Number(0.0)).expect("Promise.resolve()");
            let (n, awaited) = (note.clone(), port.clone());
            let ran = promise::then(
                ctx.jobs(),
                &started,
                Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                    let task = promise::async_call(ctx, move |ctx, task| {
                        promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                            n("ran");
                            outcome.map(Flow::Return)
                        })
                    })?;
                    Ok(Value::Object(task))
                })),
                None,
            );
            let n = note.clone();
            let finished = promise::then(
                ctx.jobs(),
                &ran,
                Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                    n(&format!("finish{}", num(&v)));
                    Ok(Value::Number(0.0))
                })),
                None,
            );
            let n = note.clone();
            let failed = promise::catch(
                ctx.jobs(),
                &finished,
                Box::new(move |_: &mut Ctx<'_>, e: Value| {
                    n(&format!("caught{}", num(&e)));
                    Ok(Value::Number(0.0))
                }),
            );
            let n = note.clone();
            let inflight = promise::finally_by_engine(
                ctx.jobs(),
                &failed,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "session-message-loader.startLoad",
            );
            observe(ctx, &inflight, note.clone(), "inflight");
            let (n, held) = (note.clone(), inflight.clone());
            let caller = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(held), move |_, outcome| {
                    n("awaited");
                    outcome.map(|_| Flow::Return(Value::Number(1.0)))
                })
            })
            .expect("caller");
            observe(ctx, &caller, note.clone(), "caller");
            settle_model_port(ctx, port, rejects);
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("caller:ok1@")), "{on_model_trace:?}");
    }
}

/// session-message-loader (package C16c): `ensurePlanSelection`'s `Promise.resolve().then(async () => { await
/// initialLoad; ... }).catch(() => { ... }).finally(() => { if (entry.planSelectionOwner === owner) ... })`, the
/// derived promise the owner's, which a selected `ensure` answers and `loadOlder` chains on (`.then(() => ...)`). The
/// engine-dependent site `session-message-loader.ensurePlanSelection` under the V8 setting; the initial load (a port's
/// answer here) fulfils or rejects.
#[test]
fn a_plan_selection_owner_s_promise_is_the_finally_of_its_read_and_follows_a_promise_under_v8() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (initial, settle) = opened_port_layer(trace, tick);
            let (t, k) = (trace.clone(), tick.clone());
            let read = Promise::<i64, i64>::resolve(Resolution::Value(0)).then_ok(move |_| {
                let (t, k) = (t.clone(), k.clone());
                Ok(Resolution::Promise(layer::async_fn(async move {
                    let value = initial.await;
                    note(&t, &k, "read");
                    value.map(Resolution::Value)
                })))
            });
            let (t, k) = (trace.clone(), tick.clone());
            let failed = read.catch(move |e| {
                note(&t, &k, &format!("caught{e}"));
                ok(0)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let owned = failed.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            observe_layer(trace, tick, &owned, "owner");
            let (t, k) = (trace.clone(), tick.clone());
            let chained = owned.then_ok(move |v| {
                note(&t, &k, &format!("older{v}"));
                ok(7)
            });
            observe_layer(trace, tick, &chained, "chained");
            layer::queue_microtask(move || if rejects { settle.reject(4) } else { settle.fulfill(3) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let initial = opened_port_model(ctx, note.clone());
            let started = promise::promise_resolve(ctx, Value::Number(0.0)).expect("Promise.resolve()");
            let (n, awaited) = (note.clone(), initial.clone());
            let read = promise::then(
                ctx.jobs(),
                &started,
                Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                    let task = promise::async_call(ctx, move |ctx, task| {
                        promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                            n("read");
                            outcome.map(Flow::Return)
                        })
                    })?;
                    Ok(Value::Object(task))
                })),
                None,
            );
            let n = note.clone();
            let failed = promise::catch(
                ctx.jobs(),
                &read,
                Box::new(move |_: &mut Ctx<'_>, e: Value| {
                    n(&format!("caught{}", num(&e)));
                    Ok(Value::Number(0.0))
                }),
            );
            let n = note.clone();
            let owned = promise::finally_by_engine(
                ctx.jobs(),
                &failed,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "session-message-loader.ensurePlanSelection",
            );
            observe(ctx, &owned, note.clone(), "owner");
            let n = note.clone();
            let chained = promise::then(
                ctx.jobs(),
                &owned,
                Some(Box::new(move |_: &mut Ctx<'_>, v: Value| {
                    n(&format!("older{}", num(&v)));
                    Ok(Value::Number(7.0))
                })),
                None,
            );
            observe(ctx, &chained, note.clone(), "chained");
            settle_model_port(ctx, initial, rejects);
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("chained:ok7@")), "{on_model_trace:?}");
    }
}

/// session-message-loader (package C16c): `loadToolOutput`'s `(async () => { const record = await retry(...); ...
/// })().finally(() => { this.toolOutputLoads.delete(key) })`, the derived promise the one `loadToolOutput` answers (and
/// shares through `toolOutputLoads`), awaited by a caller. The engine-dependent site
/// `session-message-loader.loadToolOutput` under the V8 setting; the read (a port's answer) fulfils or rejects.
#[test]
fn an_expand_read_s_shared_promise_is_the_finally_of_its_async_body_and_follows_a_promise_under_v8() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (port, settle) = opened_port_layer(trace, tick);
            let (t, k) = (trace.clone(), tick.clone());
            let body = layer::async_fn(async move {
                let value = port.await;
                note(&t, &k, "merged");
                value.map(Resolution::Value)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let load = body.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            observe_layer(trace, tick, &load, "load");
            let (t, k) = (trace.clone(), tick.clone());
            let caller = layer::async_fn(async move {
                let value = load.await;
                note(&t, &k, "awaited");
                Ok(Resolution::Value(value.unwrap_or(-1)))
            });
            observe_layer(trace, tick, &caller, "caller");
            layer::queue_microtask(move || if rejects { settle.reject(4) } else { settle.fulfill(3) });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let port = opened_port_model(ctx, note.clone());
            let (n, awaited) = (note.clone(), port.clone());
            let body = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(awaited), move |_, outcome| {
                    n("merged");
                    outcome.map(Flow::Return)
                })
            })
            .expect("the async body");
            let n = note.clone();
            let load = promise::finally_by_engine(
                ctx.jobs(),
                &body,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "session-message-loader.loadToolOutput",
            );
            observe(ctx, &load, note.clone(), "load");
            let (n, held) = (note.clone(), load.clone());
            let caller = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(held), move |_, outcome| {
                    n("awaited");
                    Ok(Flow::Return(match outcome {
                        Ok(value) => value,
                        Err(_) => Value::Number(-1.0),
                    }))
                })
            })
            .expect("caller");
            observe(ctx, &caller, note.clone(), "caller");
            settle_model_port(ctx, port, rejects);
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        let expected = if rejects { "caller:ok-1@" } else { "caller:ok3@" };
        assert!(on_model_trace.iter().any(|line| line.starts_with(expected)), "{on_model_trace:?}");
    }
}

/// global-sessions-store (package C24): `queueGlobalSessionsRefreshAfterMutation`'s `runRefreshLoop().finally(() => {
/// postMutationRefreshPromise = null; ... })`, where the loop awaits the load in flight and then a new load (two port
/// answers in turn); the derived promise is what every caller gets, awaited by a caller. The engine-dependent site
/// `global-sessions-store.queueRefresh` under the V8 setting; the second load fulfils or rejects.
#[test]
fn a_queued_refresh_s_shared_promise_is_the_finally_of_its_loop_and_follows_two_awaits_under_v8() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (first, settle_first) = opened_port_layer(trace, tick);
            let (second, settle_second) = opened_port_layer(trace, tick);
            let (t, k) = (trace.clone(), tick.clone());
            let looping = layer::async_fn(async move {
                let _ = first.await;
                note(&t, &k, "inflight");
                let value = second.await;
                note(&t, &k, "loaded");
                value.map(Resolution::Value)
            });
            let (t, k) = (trace.clone(), tick.clone());
            let refresh = looping.finally(move || {
                note(&t, &k, "finally");
                ok(0)
            });
            observe_layer(trace, tick, &refresh, "refresh");
            let (t, k) = (trace.clone(), tick.clone());
            let caller = layer::async_fn(async move {
                let value = refresh.await;
                note(&t, &k, "awaited");
                Ok(Resolution::Value(value.unwrap_or(-1)))
            });
            observe_layer(trace, tick, &caller, "caller");
            layer::queue_microtask(move || {
                settle_first.fulfill(1);
                layer::queue_microtask(move || if rejects { settle_second.reject(4) } else { settle_second.fulfill(3) });
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let first = opened_port_model(ctx, note.clone());
            let second = opened_port_model(ctx, note.clone());
            let (n, awaited_first, awaited_second) = (note.clone(), first.clone(), second.clone());
            let looping = promise::async_call(ctx, move |ctx, task| {
                let resumed = task.clone();
                promise::await_value(ctx, task, Value::Object(awaited_first), move |ctx, _| {
                    n("inflight");
                    promise::await_value(ctx, &resumed, Value::Object(awaited_second), move |_, outcome| {
                        n("loaded");
                        outcome.map(Flow::Return)
                    })
                })
            })
            .expect("the refresh loop");
            let n = note.clone();
            let refresh = promise::finally_by_engine(
                ctx.jobs(),
                &looping,
                Rc::new(move |_: &mut Ctx<'_>| {
                    n("finally");
                    Ok(Value::Undefined)
                }),
                "global-sessions-store.queueRefresh",
            );
            observe(ctx, &refresh, note.clone(), "refresh");
            let (n, held) = (note.clone(), refresh.clone());
            let caller = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(held), move |_, outcome| {
                    n("awaited");
                    Ok(Flow::Return(match outcome {
                        Ok(value) => value,
                        Err(_) => Value::Number(-1.0),
                    }))
                })
            })
            .expect("caller");
            observe(ctx, &caller, note.clone(), "caller");
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                promise::resolve(ctx.jobs(), &first, Value::Number(1.0)).expect("a number");
                settle_model_port(ctx, second, rejects);
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        let expected = if rejects { "caller:ok-1@" } else { "caller:ok3@" };
        assert!(on_model_trace.iter().any(|line| line.starts_with(expected)), "{on_model_trace:?}");
    }
}

/// context-store (package C27): `queueMicrotask(runUpdate)` is one job in FIFO order with promise reactions, the same
/// on V8 and JavaScriptCore, so the store has no engine-dependent site. A reaction to a settled promise registered
/// before the queued update runs before it, one registered after runs after it, an async function's `await` of a
/// value resumes in between by the order it was entered, and an update queued from inside a reaction runs after the
/// jobs already queued. Both engine settings must give the layer's trace.
#[test]
fn a_queued_microtask_takes_its_fifo_place_among_promise_reactions_on_both_engines() {
    let on_layer_trace = on_layer(|trace, tick| {
        let settled: P = layer::value(1);
        let (t, k) = (trace.clone(), tick.clone());
        let _ = settled.then_ok(move |v| {
            note(&t, &k, &format!("before{v}"));
            let (t, k) = (t.clone(), k.clone());
            layer::queue_microtask(move || note(&t, &k, "nested-update"));
            ok(0)
        });
        let (t, k) = (trace.clone(), tick.clone());
        layer::queue_microtask(move || note(&t, &k, "update"));
        let (t, k) = (trace.clone(), tick.clone());
        let _ = layer::async_fn(async move {
            let _ = layer::value::<i64, i64>(2).await;
            note(&t, &k, "resumed");
            ok(0)
        });
        let (t, k) = (trace.clone(), tick.clone());
        let _ = settled.then_ok(move |v| {
            note(&t, &k, &format!("after{v}"));
            ok(0)
        });
    });
    for engine in [Engine::V8, Engine::JavaScriptCore] {
        let on_model_trace = on_model_as(engine, |ctx, trace, tick| {
            let note = record(trace, tick);
            let settled = promise::new_promise();
            promise::resolve(ctx.jobs(), &settled, Value::Number(1.0)).expect("a number");
            let n = note.clone();
            let _ = promise::then(
                ctx.jobs(),
                &settled,
                Some(Box::new(move |ctx, v| {
                    n(&format!("before{}", num(&v)));
                    let n = n.clone();
                    ctx.queue(Box::new(move |_: &mut Ctx<'_>| {
                        n("nested-update");
                        Ok(())
                    }));
                    Ok(Value::Undefined)
                })),
                None,
            );
            let n = note.clone();
            ctx.queue(Box::new(move |_: &mut Ctx<'_>| {
                n("update");
                Ok(())
            }));
            let n = note.clone();
            let _ = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Number(2.0), move |_, _| {
                    n("resumed");
                    Ok(Flow::Return(Value::Undefined))
                })
            })
            .expect("the async function");
            let n = note.clone();
            let _ = promise::then(
                ctx.jobs(),
                &settled,
                Some(Box::new(move |_, v| {
                    n(&format!("after{}", num(&v)));
                    Ok(Value::Undefined)
                })),
                None,
            );
        });
        assert_eq!(on_model_trace, on_layer_trace, "engine: {engine:?}");
    }
    assert_eq!(on_layer_trace, ["before1@1", "update@1", "resumed@1", "after1@1", "nested-update@2"]);
}

/// session-actions (package C32, the site at session-actions.ts:2056): `abortCurrentOperationConfirmed`'s `catch`
/// makes `void import("@/components/ui").then(({ toast }) => toast.error(...))` and returns `false`. The import is a
/// port (`import:@/components/ui`) whose answer is wrapped (`raw.then(v => v, e => { throw e })`), the engine's opening
/// reaction first; the toast is a reaction on the wrapped answer. The awaited abort answer rejects from outside, the
/// import's answer comes in a later job (an input of its own, decision OD1: where it comes is the recording's), and
/// the caller's `await` of the entry and the engine's observation of it run before the toast on both the layer and the
/// model. No `.finally` here: the site is engine-independent (decision CD6), so the model's order is the V8 order.
#[test]
fn a_failed_stop_s_toast_runs_off_the_import_s_wrapped_answer_after_the_entry_returned() {
    for delay in [0, 3] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (abort, settle_abort) = opened_port_layer(trace, tick);
            let wrapped = abort.then(ok, Err);
            let (t, k) = (trace.clone(), tick.clone());
            let entry = layer::async_fn(async move {
                match wrapped.await {
                    Ok(_) => Ok(Resolution::Value(1)),
                    Err(_) => {
                        let (import, settle_import) = P::with_resolvers();
                        observe_layer(&t, &k, &import, "import:open");
                        let namespace = import.then(ok, Err);
                        let (t2, k2) = (t.clone(), k.clone());
                        let _ = namespace.then_ok(move |v| {
                            note(&t2, &k2, &format!("toast:ok{v}"));
                            ok(0)
                        });
                        fn later(left: i64, settle: layer::Resolvers<i64, i64>) {
                            if left == 0 {
                                settle.fulfill(5);
                            } else {
                                layer::queue_microtask(move || later(left - 1, settle));
                            }
                        }
                        layer::queue_microtask(move || later(delay, settle_import));
                        Ok(Resolution::Value(0))
                    }
                }
            });
            observe_layer(trace, tick, &entry, "entry");
            let (t, k) = (trace.clone(), tick.clone());
            let caller = entry.clone();
            let _caller = layer::async_fn(async move {
                let got = caller.await;
                note(&t, &k, &format!("caller:ok{}", got.unwrap_or(-1)));
                ok(0)
            });
            layer::queue_microtask(move || settle_abort.reject(4));
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let abort = opened_port_model(ctx, note.clone());
            let wrapped = promise::then(ctx.jobs(), &abort, None, None);
            let n = note.clone();
            let entry = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(wrapped), move |ctx, outcome| {
                    if outcome.is_ok() {
                        return Ok(Flow::Return(Value::Number(1.0)));
                    }
                    let import = promise::new_promise();
                    observe(ctx, &import, n.clone(), "import:open");
                    let namespace = promise::then(ctx.jobs(), &import, None, None);
                    let n2 = n.clone();
                    let _ = promise::then(
                        ctx.jobs(),
                        &namespace,
                        Some(Box::new(move |_: &mut Ctx<'_>, value: Value| {
                            n2(&format!("toast:{}", outcome_label(&Ok(value))));
                            Ok(Value::Number(0.0))
                        })),
                        None,
                    );
                    fn later(left: i64, import: Obj) -> devryan_client_engine::ctx::Job {
                        Box::new(move |ctx: &mut Ctx<'_>| {
                            if left == 0 {
                                promise::resolve(ctx.jobs(), &import, Value::Number(5.0)).expect("a number");
                            } else {
                                ctx.queue(later(left - 1, import));
                            }
                            Ok(())
                        })
                    }
                    ctx.queue(later(delay, import));
                    Ok(Flow::Return(Value::Number(0.0)))
                })
            })
            .expect("entry");
            observe(ctx, &entry, note.clone(), "entry");
            let n = note.clone();
            let _caller = promise::async_call(ctx, move |ctx, task| {
                promise::await_value(ctx, task, Value::Object(entry), move |_, outcome| {
                    n(&format!("caller:{}", outcome_label(&outcome)));
                    Ok(Flow::Return(Value::Number(0.0)))
                })
            })
            .expect("caller");
            settle_model_port(ctx, abort, true);
        });
        assert_eq!(on_model_trace, on_layer_trace, "delay {delay}");
        let at = |label: &str| on_model_trace.iter().position(|line| line.starts_with(label)).unwrap_or(usize::MAX);
        assert!(
            at("entry:ok0") < at("toast:ok5") && at("caller:ok0") < at("toast:ok5"),
            "delay {delay}: {on_model_trace:?}"
        );
    }
}

/// input-store (package C34): two persistences of one target queued back to back, each
/// `previous.catch(() => {}).then(operation).catch(onError).finally(cleanup)` on the queue entry the one before left
/// (the first on `Promise.resolve()`), the operation answering a port's pending promise, and
/// `waitForComposerAttachmentPersistenceForTests`'s `await Promise.all([...queues.values()])` on the second's derived
/// promise. The engine-dependent site `input-store.enqueueAttachmentPersistence` (decision CD6) under the V8 setting;
/// the first port fulfils or rejects.
#[test]
fn a_queued_persistence_chains_on_the_finally_of_the_one_before_and_the_wait_follows_it_under_v8() {
    for rejects in [false, true] {
        let on_layer_trace = on_layer(|trace, tick| {
            let (port_a, settle_a) = P::with_resolvers();
            let (port_b, settle_b) = P::with_resolvers();
            let enqueue = |previous: P, port: P, label: &'static str| -> P {
                let caught = previous.catch(|_| ok(0));
                let (t, k) = (trace.clone(), tick.clone());
                let ran = caught.then_ok(move |_| {
                    note(&t, &k, &format!("{label}:op"));
                    Ok(Resolution::Promise(port))
                });
                let (t, k) = (trace.clone(), tick.clone());
                let failed = ran.catch(move |e| {
                    note(&t, &k, &format!("{label}:error{e}"));
                    ok(0)
                });
                let (t, k) = (trace.clone(), tick.clone());
                failed.finally(move || {
                    note(&t, &k, &format!("{label}:finally"));
                    ok(0)
                })
            };
            let first = enqueue(Promise::<i64, i64>::resolve(Resolution::Value(0)), port_a, "a");
            let second = enqueue(first, port_b, "b");
            let (t, k) = (trace.clone(), tick.clone());
            let _wait = layer::async_fn(async move {
                let values = Promise::all(vec![Resolution::Promise(second)]).await;
                note(&t, &k, &format!("wait:{}", values.map(|v| v.len() as i64).unwrap_or(-1)));
                Ok::<Resolution<i64, i64>, i64>(Resolution::Value(0))
            });
            layer::queue_microtask(move || {
                if rejects {
                    settle_a.reject(4);
                } else {
                    settle_a.fulfill(3);
                }
                settle_b.fulfill(5);
            });
        });
        let on_model_trace = on_model(|ctx, trace, tick| {
            let note = record(trace, tick);
            let port_a = promise::new_promise();
            let port_b = promise::new_promise();
            let enqueue = |ctx: &mut Ctx<'_>, previous: Obj, port: Obj, label: &'static str| -> Obj {
                let caught = promise::catch(ctx.jobs(), &previous, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
                let n = note.clone();
                let ran = promise::then(
                    ctx.jobs(),
                    &caught,
                    Some(Box::new(move |_: &mut Ctx<'_>, _: Value| {
                        n(&format!("{label}:op"));
                        Ok(Value::Object(port))
                    })),
                    None,
                );
                let n = note.clone();
                let failed = promise::catch(
                    ctx.jobs(),
                    &ran,
                    Box::new(move |_: &mut Ctx<'_>, e: Value| {
                        n(&format!("{label}:error{}", num(&e)));
                        Ok(Value::Undefined)
                    }),
                );
                let n = note.clone();
                promise::finally_by_engine(
                    ctx.jobs(),
                    &failed,
                    Rc::new(move |_: &mut Ctx<'_>| {
                        n(&format!("{label}:finally"));
                        Ok(Value::Undefined)
                    }),
                    "input-store.enqueueAttachmentPersistence",
                )
            };
            let start = promise::promise_resolve(ctx, Value::Undefined).expect("Promise.resolve()");
            let first = enqueue(ctx, start, port_a.clone(), "a");
            let second = enqueue(ctx, first, port_b.clone(), "b");
            let n = note.clone();
            let _wait = promise::async_call(ctx, move |ctx, task| {
                let all = promise::all(ctx, &[Value::Object(second)])?;
                promise::await_value(ctx, task, Value::Object(all), move |_, outcome| {
                    let count = match outcome {
                        Ok(Value::Object(array)) => array.array_len().map_or(-1, |len| len as i64),
                        _ => -1,
                    };
                    n(&format!("wait:{count}"));
                    Ok(Flow::Return(Value::Number(0.0)))
                })
            })
            .expect("wait");
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                if rejects {
                    promise::settle(ctx.jobs(), &port_a, Err(Value::Number(4.0)));
                } else {
                    promise::resolve(ctx.jobs(), &port_a, Value::Number(3.0)).expect("a number");
                }
                promise::resolve(ctx.jobs(), &port_b, Value::Number(5.0)).expect("a number");
                Ok(())
            }));
        });
        assert_eq!(on_model_trace, on_layer_trace, "rejects: {rejects}");
        assert!(on_model_trace.iter().any(|line| line.starts_with("wait:1@")), "{on_model_trace:?}");
    }
}
