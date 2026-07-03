# Detour: `command_inout` needs cppTango's own version ladder

Surfaced mid-C5 (docs/18) live-proving `DeviceProxy::lock`; fixed same
session, 2026-07-03. Scoped detour, not a revision to the C5 task boundaries.

## The bug

`dev.lock(2)` against a live TangoTest instance faulted:

```text
DevFailed { errors: [DevError {
    reason: "API_ClientTooOld",
    desc: "Your client cannot lock devices. You are using a too old Tango
           release. Please, update to tango V7 or more",
    origin: "void Tango::DServer::lock_device(...) at dserverlock.cpp:79"
}] }
```

despite `admin.rs`/`ops/locking.rs` sending exactly the argin shape
cppTango's own client sends for `LockDevice`.

## First (wrong) theory: connection lifetime

`admin`/`polling`/`locking` commands are all `command_inout` calls on the
admin device — no `ClntIdent` argument in their own signatures. cppTango's
server (`cppapi/server/dserverlock.cpp`) checks a per-thread
`client_addr::client_ident` flag before allowing `LockDevice`/
`UnLockDevice(force=false)`, set (`cppapi/server/blackbox.cpp`'s
`add_cl_ident`) as a side effect of decoding a `ClntIdent` argument
elsewhere. The natural first theory: identification is *connection*-scoped,
and this client's `DeviceProxy::invoke` reconnected fresh on every top-level
call (nothing held a `ConnectionHandle` past a single `invoke()`), so no
chain of admin calls could ever land on a connection that had "seen"
`ClntIdent` before.

That diagnosis of the *reconnect-every-call* behavior was correct on its own
— and worth fixing regardless (below) — but it turned out not to be the
cause of this bug. `cppapi/server/blackbox.cpp`'s `get_client_addr` is
registered on omniORB's `serverReceiveRequest` interceptor, which fires
*per request*, always constructing a fresh `client_addr` (`client_ident =
false` by that constructor) before each one is dispatched. Identification is
reset before every single request, not persisted across them — so even a
genuinely long-lived, connection-reusing client would still start each
request "unidentified" by default.

## The real bug: `command_inout` was never version-gated

`AddObjPolling`, `LockDevice`, `DevLockStatus`, and friends are not their own
CORBA IDL operations — they are command *names* carried as the string
argument to `command_inout`. cppTango's `Connection::command_inout`
(`cppapi/client/devapi_base.cpp`) dispatches **every single command_inout
call**, unconditionally, through a version ladder:

```text
idl >= 4:  command_inout_4(command, argin, DevSource, ClntIdent)
idl >= 2:  command_inout_2(command, argin, DevSource)
else:      command_inout(command, argin)
```

`ops/command.rs` here always sent the bare `command_inout` (no `DevSource`,
no `ClntIdent`) — correct-looking (server-side dispatch already had a
passing test for it), but not what a real client sends. Because
`command_inout_4`'s dispatch handler decodes `ClntIdent` and calls
`add_cl_ident` *before* running the named command's own logic, identification
becomes available *within the very same request* that goes on to run
`DServer::lock_device` — no connection history required at all. Ordinary
commands never noticed this gap because they don't check `client_ident`;
`LockDevice`/`UnLockDevice(force=false)` are the only two commands in the
whole admin vocabulary that do.

## The fix

`ops/command.rs`'s `command_inout` now mirrors `get_attribute_config`'s
existing version-ladder shape (`attribute.rs`): encode `command` + `argin`,
then branch on `self.idl_version()` to add `DevSource::DEV` (+`ClntIdent`
for `>=4`) and call the matching wire op. This is universal — it changes the
wire shape of *every* `command_inout` call in the client (Database's
`DbImportDevice`/property commands, TangoTest's own command sweep,
everything), not just admin ones, matching real cppTango exactly. Every
existing unit-test mock asserting the wire operation name (`db.rs`,
`ops/{polling,locking,logging,properties}.rs`) was updated from
`"command_inout"` to `"command_inout_4"` — the correct wire shape for a
`DeviceProxy` with the default assumed IDL version (5).

## Kept anyway: `DeviceProxy` now caches its connection

Even though it wasn't the fix for this bug, making `DeviceProxy::invoke`
reconnect on literally every top-level call was still a real gap relative to
docs/18 decision 7's own stated intent ("A process with 5000 proxies across
100 servers holds ~100 connections, matching what omniORB-based cppTango
clients do" — only true if connections persist). `device_proxy.rs` now holds
`conn: Arc<Mutex<Option<ConnectionHandle>>>`, populated lazily on first use
and reused by every later call on that proxy (evicted only on a
connection-level error, so a dead actor self-heals on the next call rather
than staying cached forever). `Clone`ing a `DeviceProxy` shares the cache
slot; `PartialEq` was dropped from the derive (nothing depended on it —
verified no whole-struct equality assertions anywhere in the crate) since
`Mutex` doesn't implement it. Every unit-test mock that previously modeled
"each call reconnects" (two `accept()`s for `_get_name` then `_get_adm_name`)
was collapsed to one persistent connection to match.

## Live proof

Against the real, shared TangoTest instance (`sys/tg_test/1`,
`127.0.0.1:10000`) — see
`tango-client/tests/live_ops.rs::admin_poll_and_lock_round_trip_against_a_live_device`:

```text
adm_name()                          = "dserver/TangoTest/test"
admin()                             connects to the same endpoint as the target device
poll_command("State", 3000)         AddObjPolling — Ok
polling_status()                    lists the newly-polled command
stop_poll_command("State")          RemObjPolling — Ok
lock(2)                             LockDevice — Ok (was: API_ClientTooOld)
is_locked() / is_locked_by_me()     true
get_locker().pid                    == std::process::id()
unlock(false)                       UnLockDevice — Ok, counter == 0
```

`lock_validity = 2` (cppTango's own `MIN_LOCK_VALIDITY`) plus an immediate
`unlock` keeps the window this shared device is exclusively locked as short
as the test can make it; `poll_command` skips its assertions gracefully on
`API_AlreadyPolled` rather than fighting another live consumer for the same
polled object.
