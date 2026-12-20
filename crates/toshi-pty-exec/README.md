# toshi-pty-exec

Unix building blocks for launching and supervising terminal commands.
The only dependency is `libc`. There is no terminal emulator or event loop.

- **PTY I/O:** use `pty::spawn_lock()` across opening the PTY and spawning
  the child. Apply `fd::set_nonblocking` to the master before using the
  nonblocking read, write, and drain helpers.
- **Process groups:** launch each child in its own group. Inspect exits
  without reaping, signal the group while its leader's PID is pinned,
  then reap with `Child::wait`. For remaining group members,
  `DetachedIdentity` checks the leader PID and, on Linux, start times.
- **Bounded capture:** `Tail` holds up to 32 KiB plus redactor lookbehind
  in memory before spilling larger tails into a private, unlinked file.
  A custom `OutputRedactor` can withhold partial matches between reads.
  The default performs no redaction.

## Capture the last five bytes

```rust
use toshi_pty_exec::Tail;

let mut tail = Tail::with_noop(5);
tail.append(b"hello world");
let view = tail.snapshot(false);
assert_eq!(view.output, "world");
assert_eq!(view.total_bytes, 11);
assert!(view.truncated);
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option (`Apache-2.0 OR MIT`).
