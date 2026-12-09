use super::*;

#[cfg(unix)]
use crate::scrollback::graphics::file::{removable_temp_file, sticky_temp_roots};

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn file_transmission_is_disabled_by_default() {
    let mut graphics = GraphicsStore::default();
    assert!(!graphics.policy().allow_file_transmission);
    let path = temp_file("tty-graphics-protocol-disabled.rgb", &rgb_4x2());
    let shown = path.to_string_lossy().into_owned();
    for (medium, id) in [('f', 501), ('t', 502)] {
        let reply = file_apc(&mut graphics, medium, id, &shown);
        assert_eq!(
            reply.into_bytes(),
            enotsup_reply(id, 0),
            "t={medium} must be ENOTSUP by default"
        );
    }
    assert!(path.exists(), "disabled t=t never unlinks");
    assert!(graphics.data.is_empty());
    let _ = std::fs::remove_file(&path);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn file_transmission_reads_only_bounded_regular_files_when_enabled() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        allow_file_transmission: true,
        ..GraphicsPolicy::default()
    });
    let raw = rgb_4x2();
    let path = temp_file("regular.rgb", &raw);
    let shown = path.to_string_lossy().into_owned();
    assert!(file_apc(&mut graphics, 'f', 511, &shown).contains("OK"));
    assert_eq!(
        graphics.data.get(&511).map(|d| d.bytes.to_vec()),
        Some(raw.clone())
    );
    assert!(path.exists(), "t=f never unlinks");

    let dir = std::env::temp_dir().to_string_lossy().into_owned();
    assert!(file_apc(&mut graphics, 'f', 512, &dir).contains("EBADF:not a regular file"));
    assert!(file_apc(&mut graphics, 'f', 513, "relative.rgb").contains("EINVAL"));
    let missing = format!("{shown}.missing");
    assert!(file_apc(&mut graphics, 'f', 514, &missing).contains("EBADF"));

    // Compressed file contents go through the same zlib path.
    #[cfg(feature = "graphics")]
    {
        let packed = temp_file("regular.rgb.z", &zlib(&raw));
        let payload = format!(
            "Ga=t,t=f,o=z,f=24,s=4,v=2,i=515;{}",
            STANDARD.encode(packed.to_string_lossy().as_bytes())
        );
        let (reply, _) = graphics.handle_apc(payload.as_bytes(), 0, 0, false);
        assert_eq!(reply, [ok_reply(515, 0)]);
        let _ = std::fs::remove_file(&packed);
    }

    graphics.set_policy(GraphicsPolicy {
        allow_file_transmission: true,
        max_bytes: graphics.bytes + 8,
        ..GraphicsPolicy::default()
    });
    assert!(file_apc(&mut graphics, 'f', 516, &shown).contains("ENOSPC"));
    let _ = std::fs::remove_file(&path);
}

#[cfg(unix)]
#[test]
fn temp_file_transmission_unlinks_only_marked_temp_files() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        allow_file_transmission: true,
        ..GraphicsPolicy::default()
    });
    let marked = temp_file("tty-graphics-protocol-unlink.rgb", &rgb_4x2());
    let reply = file_apc(&mut graphics, 't', 521, &marked.to_string_lossy());
    assert!(reply.contains("OK"), "{reply}");
    assert!(
        !marked.exists(),
        "marked temp file is unlinked after reading"
    );

    let unmarked = temp_file("keep-me.rgb", &rgb_4x2());
    let reply = file_apc(&mut graphics, 't', 522, &unmarked.to_string_lossy());
    assert!(reply.contains("OK"), "{reply}");
    assert!(unmarked.exists(), "unmarked temp file is never unlinked");
    let _ = std::fs::remove_file(&unmarked);
    assert!(
        removable_temp_file(std::path::Path::new("/etc/tty-graphics-protocol-passwd")).is_none()
    );
}

/// F2: `t=t` unlinks only a marked regular file that is a direct child of
/// a canonical sticky system temp root (`/tmp`, `/var/tmp`); never a
/// symlink, never inside a (non-sticky, renameable) subdirectory.
#[cfg(unix)]
#[test]
fn temp_file_unlink_rejects_symlinks_and_nested_directories() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        allow_file_transmission: true,
        ..GraphicsPolicy::default()
    });
    let root = std::path::PathBuf::from("/tmp");
    let roots = sticky_temp_roots();
    assert!(roots.iter().all(|r| {
        [
            std::path::Path::new("/tmp"),
            std::path::Path::new("/var/tmp"),
        ]
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .any(|p| &p == r)
    }));
    let target = temp_file("tty-graphics-protocol-target.rgb", &rgb_4x2());
    let link = target.with_file_name(format!(
        "{}-link-tty-graphics-protocol.rgb",
        target
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    ));
    assert!(std::os::unix::fs::symlink(&target, &link).is_ok());
    assert!(removable_temp_file(&link).is_none());
    let reply = file_apc(&mut graphics, 't', 541, &link.to_string_lossy());
    assert!(reply.contains("OK"), "{reply}");
    assert!(link.symlink_metadata().is_ok(), "symlink is never unlinked");
    assert!(target.exists(), "symlink target is never unlinked");

    let nested = temp_file("nested-dir", &[]);
    let _ = std::fs::remove_file(&nested);
    assert!(std::fs::create_dir(&nested).is_ok());
    // A user-made directory (as an arbitrary `TMPDIR` would be) is never
    // trusted as a temp root.
    assert!(nested.canonicalize().is_ok_and(|dir| !roots.contains(&dir)));
    let inner = temp_file_in(&nested, "tty-graphics-protocol-inner.rgb", &rgb_4x2());
    assert!(removable_temp_file(&inner).is_none());
    let reply = file_apc(&mut graphics, 't', 542, &inner.to_string_lossy());
    assert!(reply.contains("OK"), "{reply}");
    assert!(
        inner.exists(),
        "files below a temp subdirectory are never unlinked"
    );

    // The direct child itself resolves to its canonical path.
    let canonical = root
        .canonicalize()
        .ok()
        .map(|root| root.join(target.file_name().unwrap_or_default()));
    assert_eq!(removable_temp_file(&target), canonical);

    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_file(&target);
    let _ = std::fs::remove_file(&inner);
    let _ = std::fs::remove_dir(&nested);
}

/// F3: revoking file transmission between chunks revokes the transfer
/// before any file read or temp-file unlink.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn chunked_file_transfer_rechecks_policy_on_completion() {
    let mut graphics = GraphicsStore::default();
    graphics.set_policy(GraphicsPolicy {
        allow_file_transmission: true,
        ..GraphicsPolicy::default()
    });
    let marked = temp_file("tty-graphics-protocol-revoked.rgb", &rgb_4x2());
    let path = marked.to_string_lossy().into_owned();
    let (head, tail) = path.as_bytes().split_at(path.len() / 2);
    let first = format!("Ga=T,t=t,f=24,s=4,v=2,i=531,m=1;{}", STANDARD.encode(head));
    let (reply, _) = graphics.handle_apc(first.as_bytes(), 0, 0, false);
    assert!(reply.is_empty());
    graphics.set_policy(GraphicsPolicy::default());
    let last = format!("Gm=0;{}", STANDARD.encode(tail));
    let (reply, _) = graphics.handle_apc(last.as_bytes(), 0, 0, false);
    assert_eq!(reply, [enotsup_reply(531, 0)]);
    assert!(marked.exists(), "revoked t=t never unlinks");
    assert!(graphics.data.is_empty());
    let _ = std::fs::remove_file(&marked);
}
