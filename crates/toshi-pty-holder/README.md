# toshi-pty-holder

Standalone per-PTY holder library and binary owning an authoritative
[`toshi-vt`](https://crates.io/crates/toshi-vt) terminal instance over a
private, token-authenticated Unix domain socket.

One holder process runs one child on one PTY inside a single-threaded `poll`
loop, persisting pane state and scrollback across parent daemon restarts.

## Features

- **Authoritative VT state**: feeds child PTY output directly into `toshi-vt`
  and serves live snapshots, resize events, input writes, signals, and
  foreground-process metadata over a binary Unix-socket protocol.
- **Process hardening & isolation**: disables core dumps / ptrace where
  supported, authenticates clients with a 32-byte token passed over
  `--token-fd`, enforces private directory and socket permissions, and strips
  dangerous environment variables when launched in `--sandboxed` mode.
- **Library + thin binary**: install directly as `toshi-pty-holder` or embed
  via a 3-line wrapper calling `toshi_pty_holder::run()`.

## Usage as a library wrapper

```rust,no_run
fn main() {
    toshi_pty_holder::run();
}
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option (`Apache-2.0 OR MIT`).
