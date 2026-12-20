use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::Duration;
use toshi_pty_exec::{CtrlPipe, ReadEvent, fd, pty};

fn flags(file: &File) -> io::Result<libc::c_int> {
    // SAFETY: F_GETFD only inspects the open descriptor.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
    if flags < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(flags)
    }
}

#[test]
fn descriptor_flags_and_pipe_events() -> io::Result<()> {
    let CtrlPipe { read, write } = CtrlPipe::new()?;
    let mut input = File::from(read);
    let output = File::from(write);
    assert_ne!(flags(&input)? & libc::FD_CLOEXEC, 0);
    assert_ne!(flags(&output)? & libc::FD_CLOEXEC, 0);
    let mut buf = [0; 32];
    fd::set_nonblocking(input.as_raw_fd())?;
    assert_eq!(
        pty::read_nonblocking(&mut input, false, &mut buf)?,
        ReadEvent::WouldBlock
    );
    // SAFETY: the live file owns this descriptor; serialize with any spawns.
    let guard = pty::spawn_lock();
    unsafe { fd::clear_cloexec(output.as_raw_fd())? };
    assert_eq!(flags(&output)? & libc::FD_CLOEXEC, 0);
    let mut output = fd::cloexec(output)?;
    drop(guard);
    assert_ne!(flags(&output)? & libc::FD_CLOEXEC, 0);
    output.write_all(b"message")?;
    pty::poll_readable(&input, false, 100)?;
    assert_eq!(
        pty::read_nonblocking(&mut input, false, &mut buf)?,
        ReadEvent::Data(7)
    );
    assert_eq!(&buf[..7], b"message");
    drop(output);
    assert_eq!(
        pty::read_nonblocking(&mut input, false, &mut buf)?,
        ReadEvent::Eof
    );
    Ok(())
}

#[test]
fn full_pipe_reports_partial_progress_then_would_block() -> io::Result<()> {
    let CtrlPipe {
        read: _reader,
        write,
    } = CtrlPipe::new()?;
    let mut file = File::from(write);
    fd::set_nonblocking(file.as_raw_fd())?;
    let data = vec![0; 4 * 1024 * 1024];
    let written = pty::write_nonblocking(&mut file, &data, Duration::ZERO)?;
    assert!(written > 0 && written < data.len());
    assert!(
        matches!(pty::write_nonblocking(&mut file,&data,Duration::from_millis(5)),Err(e) if e.kind()==io::ErrorKind::WouldBlock)
    );
    Ok(())
}

fn size(file: &File) -> io::Result<(u16, u16)> {
    let mut window = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the ioctl writes the window size to this live record.
    if unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCGWINSZ as _, &mut window) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((window.ws_row, window.ws_col))
}

#[test]
fn real_terminal_resizes_writes_drains_and_closes() -> io::Result<()> {
    let (mut master, mut slave) = {
        let _lock = pty::spawn_lock();
        pty::open_pty_default()?
    };
    for file in [&master, &slave] {
        assert!(file.as_raw_fd() > libc::STDERR_FILENO);
        assert_ne!(flags(file)? & libc::FD_CLOEXEC, 0);
        fd::set_nonblocking(file.as_raw_fd())?;
    }
    assert_eq!(size(&slave)?, (24, 80));
    for (rows, cols) in [(0, 80), (24, 0)] {
        assert!(
            matches!(pty::resize_pty(&master,rows,cols),Err(e) if e.kind()==io::ErrorKind::InvalidInput)
        );
    }
    pty::resize_pty(&master, 36, 95)?;
    assert_eq!(size(&slave)?, (36, 95));
    slave.write_all(b"ready")?;
    pty::poll_readable(&master, false, 1000)?;
    let mut data = Vec::new();
    pty::drain_queued(&mut master, true, |chunk| data.extend_from_slice(chunk))?;
    assert_eq!(data, b"ready");
    assert_eq!(
        pty::write_nonblocking(&mut master, b"ok\n", Duration::from_secs(1))?,
        3
    );
    pty::poll_readable(&slave, false, 1000)?;
    data.clear();
    pty::drain_queued(&mut slave, false, |chunk| data.extend_from_slice(chunk))?;
    assert_eq!(data, b"ok\n");
    drop(slave);
    pty::drain_queued(&mut master, true, |_| {})?;
    pty::poll_readable(&master, false, 1000)?;
    assert_eq!(
        pty::read_nonblocking(&mut master, true, &mut [0; 16])?,
        ReadEvent::Eof
    );
    Ok(())
}

#[test]
fn executable_requires_a_regular_file_and_signals_have_readable_names() {
    assert!(pty::is_executable("/bin/sh"));
    assert!(!pty::is_executable("/bin"));
    assert!(!pty::is_executable("bad\0path"));
    assert_eq!(pty::signal_name(libc::SIGTERM), "SIGTERM");
    assert_eq!(pty::signal_name(999), "SIG999");
}
