//! Whether the password prompt of polkit accepts a face.
//!
//! It must not when a face is registered. Otherwise whoever passes for the user once
//! could register themselves.

use std::collections::BTreeSet;
use std::path::Path;

/// Where PAM looks, first match first.
pub const PAM_DIRS: [&str; 3] = ["/etc/pam.d", "/usr/lib/pam.d", "/usr/etc/pam.d"];
const SERVICE: &str = "polkit-1";
/// This one and others for Linux.
const FACE_PROGRAMS: [&str; 5] = ["face-auth", "face_auth", "authface", "howdy", "howy"];

/// Also true if that cannot be told.
pub fn accepts_face(dirs: &[&Path]) -> bool {
    mentions_face(SERVICE, dirs, &mut BTreeSet::new()).unwrap_or(true)
}

fn mentions_face(service: &str, dirs: &[&Path], seen: &mut BTreeSet<String>) -> Option<bool> {
    if !seen.insert(service.to_string()) {
        return Some(false);
    }
    let path = if service.starts_with('/') {
        Path::new(service).to_path_buf()
    } else {
        dirs.iter().map(|dir| dir.join(service)).find(|path| path.exists())?
    };
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).replace("\\\n", " ");
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        if FACE_PROGRAMS.iter().any(|name| line.contains(name)) {
            return Some(true);
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let included = match words.as_slice() {
            ["@include", name, ..] => Some(name),
            [_, "include" | "substack", name, ..] => Some(name),
            _ => None,
        };
        if let Some(name) = included {
            if mentions_face(name, dirs, seen)? {
                return Some(true);
            }
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(files: &[(&str, &str)]) -> bool {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("face-setup-{}-{n}", std::process::id()));
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let answer = accepts_face(&[&dir.join("etc"), &dir.join("lib")]);
        std::fs::remove_dir_all(&dir).unwrap();
        answer
    }

    #[test]
    fn finds_a_face_through_includes() {
        let polkit = ("lib/polkit-1", "auth include system-auth\n");
        let clean = ("etc/system-auth", "auth required pam_unix.so\nauth include polkit-1\n");
        assert!(!accepts(&[polkit, clean]));
        for line in [
            "auth sufficient pam_exec.so quiet /usr/local/bin/face-auth",
            "auth sufficient \\\n /usr/local/lib/security/pam_authface.so",
            "auth sufficient pam_howdy.so",
            "auth substack deeper",
            "@include deeper",
        ] {
            let deeper = ("lib/deeper", "auth sufficient pam_authface.so\n");
            assert!(accepts(&[polkit, ("etc/system-auth", line), deeper]), "{line}");
        }
    }

    #[test]
    fn a_comment_is_no_face_and_etc_comes_first() {
        let own = ("etc/polkit-1", "# not with face-auth\nauth required pam_unix.so\n");
        assert!(!accepts(&[own, ("lib/polkit-1", "auth sufficient pam_authface.so\n")]));
    }

    #[test]
    fn unknown_counts_as_a_face() {
        assert!(accepts(&[("etc/other", "")]));
        assert!(accepts(&[("etc/polkit-1", "auth include missing\n")]));
    }

    #[test]
    fn this_computer_asks_for_a_password() {
        let dirs = PAM_DIRS.map(Path::new);
        if dirs.iter().any(|dir| dir.join(SERVICE).exists()) {
            assert!(!accepts_face(&dirs), "the password prompt accepts a face");
        }
    }
}
