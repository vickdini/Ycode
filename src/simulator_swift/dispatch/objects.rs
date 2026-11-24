//! `DispatchWorkItem` and timer sources (`DispatchSourceTimer`).
//!
//! A work item is a host object: the object header, the block it runs, a dispatch
//! group that tracks its submissions (so `wait` waits for them), and a flags word:
//! cancelled, waited on, done (run or skipped), and the number of runs from bit 8.
//! Submitting an item
//! queues a host function with the item as its context (`dispatch_group_async_f`)
//! that skips cancelled items, runs the block, and then delivers the
//! notifications `notify(queue:execute:)` registered. As in libdispatch, an item
//! that was waited on may not run twice.
//!
//! Timer sources are the simulator's: `makeTimerSource` creates one, and the
//! `OS_dispatch_source` extension methods forward to the C `dispatch_source_*`
//! functions, copying handler blocks first.

use super::*;

/// Work item fields after the object header: the block, the group, the flags.
pub(super) const WORK_ITEM_BLOCK: u64 = 16;
pub(super) const WORK_ITEM_GROUP: u64 = 24;
const WORK_ITEM_FLAGS: u64 = 32;
pub(super) const WORK_ITEM_SIZE: u64 = 40;
const CANCELLED: u64 = 1;
const WAITED: u64 = 2;
const DONE: u64 = 4;
const RUN: u64 = 1 << 8;

/// Dispatch thunks of the resilient class's `cancel()`, `isCancelled`, and
/// `notify(qos:flags:queue:execute:)`.
pub(super) const WORK_ITEM_CANCEL: &str = "_$s8Dispatch0A8WorkItemC6cancelyyFTj";
pub(super) const WORK_ITEM_IS_CANCELLED: &str = "_$s8Dispatch0A8WorkItemC11isCancelledSbvgTj";
pub(super) const WORK_ITEM_NOTIFY: &str = "_$s8Dispatch0A8WorkItemC6notify3qos5flags5queue7executeyAA0A3QoSV_AA0abC5FlagsVSo012OS_dispatch_G0CyyXBtFTj";
/// The host function a queue runs for a submitted item, with the item in x0.
pub(super) const WORK_ITEM_RUN: &str = "$ycode_dispatch_work_item_run";

pub(super) const MAKE_TIMER: &str = "_$sSo18OS_dispatch_sourceC8DispatchE15makeTimerSource5flags5queueSo0a1_b1_C6_timer_pAbCE0F5FlagsV_So0a1_b1_I0CSgtFZ";
pub(super) const SET_EVENT_HANDLER: &str = "_$sSo18OS_dispatch_sourceP8DispatchE15setEventHandler3qos5flags7handleryAC0D3QoSV_AC0D13WorkItemFlagsVyyXBSgtF";
pub(super) const SET_CANCEL_HANDLER: &str = "_$sSo18OS_dispatch_sourceP8DispatchE16setCancelHandler3qos5flags7handleryAC0D3QoSV_AC0D13WorkItemFlagsVyyXBSgtF";
pub(super) const SOURCE_CANCEL: &str = "_$sSo18OS_dispatch_sourceP8DispatchE6cancelyyF";
pub(super) const SOURCE_RESUME: &str = "_$sSo18OS_dispatch_sourceP8DispatchE6resumeyyF";
pub(super) const SOURCE_SUSPEND: &str = "_$sSo18OS_dispatch_sourceP8DispatchE7suspendyyF";
pub(super) const SOURCE_ACTIVATE: &str = "_$sSo18OS_dispatch_sourceP8DispatchE8activateyyF";
pub(super) const SOURCE_IS_CANCELLED: &str =
    "_$sSo18OS_dispatch_sourceP8DispatchE11isCancelledSbvg";
pub(super) const SCHEDULE_INTERVAL: &str = "_$sSo24OS_dispatch_source_timerP8DispatchE8schedule8deadline9repeating6leewayyAC0E4TimeV_AC0eJ8IntervalOAKtF";
pub(super) const SCHEDULE_SECONDS: &str = "_$sSo24OS_dispatch_source_timerP8DispatchE8schedule8deadline9repeating6leewayyAC0E4TimeV_SdAC0eJ8IntervalOtF";
pub(super) const TIMER_FLAGS_ACCESSOR: &str = "_$sSo18OS_dispatch_sourceC8DispatchE10TimerFlagsVMa";
pub(super) const TIMER_FLAGS_SET_ALGEBRA: &str =
    "_$sSo18OS_dispatch_sourceC8DispatchE10TimerFlagsVs10SetAlgebraACMc";

/// The C functions and private imports these forward to.
pub(super) const IMPORTS: [&str; 12] = [
    "_dispatch_suspend",
    "_dispatch_resume",
    "_dispatch_activate",
    "_dispatch_source_set_timer",
    "_dispatch_source_set_event_handler",
    "_dispatch_source_set_cancel_handler",
    "_dispatch_source_cancel",
    "_dispatch_source_testcancel",
    "_dispatch_group_async_f",
    "__Block_copy",
    "_swift_retain",
    "$ycode_dispatch_timer_create",
];

pub(super) const HANDLERS: [&str; 15] = [
    WORK_ITEM_CANCEL,
    WORK_ITEM_IS_CANCELLED,
    WORK_ITEM_NOTIFY,
    WORK_ITEM_RUN,
    MAKE_TIMER,
    SET_EVENT_HANDLER,
    SET_CANCEL_HANDLER,
    SOURCE_CANCEL,
    SOURCE_RESUME,
    SOURCE_SUSPEND,
    SOURCE_ACTIVATE,
    SOURCE_IS_CANCELLED,
    SCHEDULE_INTERVAL,
    SCHEDULE_SECONDS,
    TIMER_FLAGS_ACCESSOR,
];

/// Calls the guest functions in order, each with up to three arguments, then
/// returns with `x0 = result`. There is at least one call.
fn call_each(calls: Vec<(u64, [u64; 3])>, result: u64) -> Outcome {
    let mut data = vec![result];
    for (target, args) in calls {
        data.push(target);
        data.extend(args);
    }
    next_call(data)
}

/// Calls the first of the (target, three arguments) entries after `data[0]`.
fn next_call(data: Vec<u64>) -> Outcome {
    let [target, a, b, c] = [data[1], data[2], data[3], data[4]];
    let mut rest = vec![data[0]];
    rest.extend_from_slice(&data[5..]);
    Outcome::Call {
        target,
        args: vec![a, b, c],
        context: None,
        resume: |_, call, data| {
            if data.len() < 5 {
                call.x[0] = data[0];
                return Ok(Outcome::Return);
            }
            Ok(next_call(data.to_vec()))
        },
        data: rest,
    }
}

/// Runs `calls` in order and returns `result` in x0, or returns at once when there
/// is nothing to call.
fn sequence(call: &mut SwiftCall<'_>, calls: Vec<(u64, [u64; 3])>, result: u64) -> Outcome {
    if calls.is_empty() {
        call.x[0] = result;
        return Outcome::Return;
    }
    call_each(calls, result)
}

fn flags(call: &SwiftCall<'_>, item: u64) -> Result<u64, String> {
    call.host.read_u64(item + WORK_ITEM_FLAGS)
}

/// Counts a run of the item, which libdispatch forbids once it was waited on.
fn count_run(call: &mut SwiftCall<'_>, item: u64) -> Result<(), String> {
    let flags = flags(call, item)?;
    if flags & WAITED != 0 && flags >= RUN {
        return Err(
            "BUG IN CLIENT OF LIBDISPATCH: A block object may not be both run more than once and waited for."
                .into(),
        );
    }
    call.host.write_u64(item + WORK_ITEM_FLAGS, flags + RUN)
}

/// Marks the item waited on, before `wait` blocks.
pub(super) fn mark_waited(call: &mut SwiftCall<'_>, item: u64) -> Result<(), String> {
    let flags = flags(call, item)?;
    if flags >= 2 * RUN {
        return Err(
            "BUG IN CLIENT OF LIBDISPATCH: A block object may not be both run more than once and waited for."
                .into(),
        );
    }
    call.host.write_u64(item + WORK_ITEM_FLAGS, flags | WAITED)
}

/// Runs the item's block on the calling thread unless it was cancelled, then
/// delivers its notifications. `release` drops the reference a submission held.
pub(super) fn perform(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    item: u64,
    release: bool,
) -> Result<Outcome, String> {
    let cancelled = flags(call, item)? & CANCELLED != 0;
    if !cancelled {
        count_run(call, item)?;
    }
    let block = call.host.read_u64(item + WORK_ITEM_BLOCK)?;
    let invoke = call.host.read_u64(block + 16)?;
    let mut calls = Vec::new();
    if !cancelled {
        calls.push((invoke, [block, 0, 0]));
    }
    let imports = &state.dispatch.imports;
    // Notifications go out once the block ran (or was skipped).
    for (queue, notification) in state
        .dispatch
        .notifications
        .remove(&item)
        .unwrap_or_default()
    {
        calls.push((imports[DISPATCH_ASYNC], [queue, notification, 0]));
        calls.push((imports[BLOCK_RELEASE], [notification, 0, 0]));
    }
    let flags = flags(call, item)?;
    call.host.write_u64(item + WORK_ITEM_FLAGS, flags | DONE)?;
    if release {
        calls.push((imports[SWIFT_RELEASE], [item, 0, 0]));
    }
    Ok(sequence(call, calls, 0))
}

pub(super) fn call(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Option<Result<Outcome, String>> {
    let stub = |name: &str| state.dispatch.imports[name];
    Some(match call.name {
        // The item in x0, from dispatch_group_async_f or the main queue.
        WORK_ITEM_RUN => {
            let item = call.x[0];
            perform(state, call, item, true)
        }
        WORK_ITEM_CANCEL => (|| {
            let item = call.x[20];
            let flags = flags(call, item)?;
            call.host
                .write_u64(item + WORK_ITEM_FLAGS, flags | CANCELLED)?;
            Ok(Outcome::Return)
        })(),
        WORK_ITEM_IS_CANCELLED => flags(call, call.x[20]).map(|flags| {
            call.x[0] = u64::from(flags & CANCELLED != 0);
            Outcome::Return
        }),
        // QoS and flags by address, the queue, the block, and the item in x20.
        // The block is copied: it runs on the queue once the item has run.
        WORK_ITEM_NOTIFY => {
            let [queue, block, item] = [call.x[2], call.x[3], call.x[20]];
            Ok(Outcome::Call {
                target: stub("__Block_copy"),
                args: vec![block],
                context: None,
                resume: |state, call, data| {
                    let [queue, item] = [data[0], data[1]];
                    let copied = call.x[0];
                    if flags(call, item)? & DONE != 0 {
                        let imports = &state.dispatch.imports;
                        let calls = vec![
                            (imports[DISPATCH_ASYNC], [queue, copied, 0]),
                            (imports[BLOCK_RELEASE], [copied, 0, 0]),
                        ];
                        return Ok(call_each(calls, 0));
                    }
                    state
                        .dispatch
                        .notifications
                        .entry(item)
                        .or_default()
                        .push((queue, copied));
                    Ok(Outcome::Return)
                },
                data: vec![queue, item],
            })
        }
        // The flags by address, the queue (nil for a global queue), and the
        // metatype in x20.
        MAKE_TIMER => Ok(forward(
            stub("$ycode_dispatch_timer_create"),
            vec![call.x[1]],
            returned,
            0,
        )),
        // QoS and flags by address, the optional block, Self, and the source in
        // x20.
        SET_EVENT_HANDLER | SET_CANCEL_HANDLER => {
            let setter = if call.name == SET_EVENT_HANDLER {
                stub("_dispatch_source_set_event_handler")
            } else {
                stub("_dispatch_source_set_cancel_handler")
            };
            let [block, source] = [call.x[2], call.x[20]];
            if block == 0 {
                return Some(Ok(forward(setter, vec![source, 0], returned, 0)));
            }
            Ok(Outcome::Call {
                target: stub("__Block_copy"),
                args: vec![block],
                context: None,
                resume: |state, call, data| {
                    let [setter, source] = [data[0], data[1]];
                    let copied = call.x[0];
                    let release = state.dispatch.imports[BLOCK_RELEASE];
                    // The source keeps its own reference.
                    Ok(call_each(
                        vec![(setter, [source, copied, 0]), (release, [copied, 0, 0])],
                        0,
                    ))
                },
                data: vec![setter, source],
            })
        }
        SOURCE_CANCEL => Ok(forward(
            stub("_dispatch_source_cancel"),
            vec![call.x[20]],
            returned,
            0,
        )),
        SOURCE_RESUME => Ok(forward(
            stub("_dispatch_resume"),
            vec![call.x[20]],
            returned,
            0,
        )),
        SOURCE_SUSPEND => Ok(forward(
            stub("_dispatch_suspend"),
            vec![call.x[20]],
            returned,
            0,
        )),
        SOURCE_ACTIVATE => Ok(forward(
            stub("_dispatch_activate"),
            vec![call.x[20]],
            returned,
            0,
        )),
        SOURCE_IS_CANCELLED => Ok(forward(
            stub("_dispatch_source_testcancel"),
            vec![call.x[20]],
            |_, call, _| {
                call.x[0] = u64::from(call.x[0] != 0);
                Ok(Outcome::Return)
            },
            0,
        )),
        // The deadline, the repeat interval, and the leeway by address, and the
        // source in x20. `.never` repeats never: a one-shot timer.
        SCHEDULE_INTERVAL => (|| {
            let deadline = call.host.read_u64(call.x[0])?;
            let interval = interval_nanoseconds(call.host, call.x[1])?;
            let interval = if interval == i64::MAX {
                FOREVER
            } else {
                interval.max(0) as u64
            };
            let leeway = interval_nanoseconds(call.host, call.x[2])?.max(0) as u64;
            Ok(forward(
                stub("_dispatch_source_set_timer"),
                vec![call.x[20], deadline, interval, leeway],
                returned,
                0,
            ))
        })(),
        // The repeat interval in seconds arrives in d0.
        SCHEDULE_SECONDS => (|| {
            let deadline = call.host.read_u64(call.x[0])?;
            let seconds = f64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            let interval = clamp_nanoseconds(seconds * NSEC_PER_SEC);
            let interval = if interval == i64::MAX {
                FOREVER
            } else {
                interval.max(0) as u64
            };
            let leeway = interval_nanoseconds(call.host, call.x[1])?.max(0) as u64;
            Ok(forward(
                stub("_dispatch_source_set_timer"),
                vec![call.x[20], deadline, interval, leeway],
                returned,
                0,
            ))
        })(),
        TIMER_FLAGS_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.dispatch.timer_flags_metadata, 0];
            Ok(Outcome::Return)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::SwiftHost;
    use super::super::super::test_support::*;
    use super::*;

    const INVOKE: u64 = 0x9000;

    fn work_item(state: &SwiftState, host: &mut TestHost) -> u64 {
        let block = host.alloc(32).unwrap();
        host.write_u64(block + 16, INVOKE).unwrap();
        let item =
            abi::alloc_object(host, state.dispatch.work_item_metadata, WORK_ITEM_SIZE).unwrap();
        host.write_u64(item + WORK_ITEM_BLOCK, block).unwrap();
        host.write_u64(item + WORK_ITEM_GROUP, 0x88).unwrap();
        item
    }

    fn run_on(state: &mut SwiftState, host: &mut TestHost, name: &str, item: u64) -> (u64, usize) {
        let mut runs = 0;
        let mut x = [0; 32];
        x[20] = item;
        run_guest(state, host, name, &mut x, &mut |target, _, _| {
            assert_eq!(target, INVOKE);
            runs += 1;
        })
        .unwrap();
        (x[0], runs)
    }

    #[test]
    fn work_items_cancel_perform_and_refuse_a_second_run_after_wait() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let item = work_item(&state, &mut host);
        assert_eq!(
            run_on(&mut state, &mut host, WORK_ITEM_IS_CANCELLED, item).0,
            0
        );
        assert_eq!(run_on(&mut state, &mut host, WORK_ITEM_PERFORM, item).1, 1);
        // A cancelled item no longer runs.
        run_on(&mut state, &mut host, WORK_ITEM_CANCEL, item);
        assert_eq!(
            run_on(&mut state, &mut host, WORK_ITEM_IS_CANCELLED, item).0,
            1
        );
        assert_eq!(run_on(&mut state, &mut host, WORK_ITEM_PERFORM, item).1, 0);

        // Once waited on, an item that already ran may not run again.
        let waited = work_item(&state, &mut host);
        run_on(&mut state, &mut host, WORK_ITEM_PERFORM, waited);
        // `wait()` marks the item before it waits in dispatch_group_wait.
        let mut x = [0; 32];
        x[20] = waited;
        let mut v = [[0; 16]; 32];
        let wait = state.call(&mut SwiftCall {
            name: WORK_ITEM_WAIT,
            x: &mut x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host: &mut host,
        });
        assert_eq!(
            wait.unwrap().unwrap(),
            state.dispatch.imports[DISPATCH_GROUP_WAIT]
        );
        let mut x = [0; 32];
        x[20] = waited;
        let error = run_guest(
            &mut state,
            &mut host,
            WORK_ITEM_PERFORM,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap_err();
        assert!(
            error.contains("run more than once and waited for"),
            "{error}"
        );
    }
}
